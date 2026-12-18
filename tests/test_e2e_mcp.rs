//! End-to-end tests: start the real `mcp-tandoor` binary against a running Tandoor and
//! drive it over Streamable HTTP, the way an MCP client (Claude, Obot, …) does.
//!
//! Needs `TANDOOR_BASE_URL` and `TANDOOR_AUTH_TOKEN`; `scripts/start_tandoor.sh` starts a
//! throwaway Tandoor of any version and prints a token. Every test creates its own data
//! with a unique suffix and deletes it again, so they also run against a non-empty Tandoor.

mod common;

use chrono::{Duration as ChronoDuration, Local};
use serde_json::{json, Value};
use serial_test::serial;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The number of tools the server exposes. Change it together with the tool list.
const EXPECTED_TOOLS: usize = 57;

struct McpServer {
    child: Child,
    url: String,
    http: reqwest::Client,
}

impl Drop for McpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl McpServer {
    async fn start() -> Self {
        common::init_test_logging();
        let base_url = std::env::var("TANDOOR_BASE_URL")
            .unwrap_or_else(|_| "http://localhost:8080".to_string());
        let token = std::env::var("TANDOOR_AUTH_TOKEN")
            .expect("TANDOOR_AUTH_TOKEN must be set (see scripts/start_tandoor.sh)");

        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("free port")
            .port();
        let child = Command::new(env!("CARGO_BIN_EXE_mcp-tandoor"))
            .env("TANDOOR_BASE_URL", base_url)
            .env("TANDOOR_AUTH_TOKEN", token)
            .env("BIND_ADDR", format!("127.0.0.1:{port}"))
            .env_remove("MCP_ALLOWED_HOSTS")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start mcp-tandoor");

        let server = Self {
            child,
            url: format!("http://127.0.0.1:{port}/mcp"),
            http: reqwest::Client::new(),
        };
        // Ready once it answers JSON-RPC; startup includes a Tandoor auth check
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if server.try_rpc("tools/list", json!({})).await.is_ok() {
                return server;
            }
            assert!(
                Instant::now() < deadline,
                "mcp-tandoor did not start within 30s"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn try_rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let response = self
            .http
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {text}"));
        }
        // Streamable HTTP answers with SSE frames; the JSON-RPC response is a `data:` line
        text.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .find(|v| v.get("id").is_some())
            .or_else(|| serde_json::from_str(&text).ok())
            .ok_or_else(|| format!("no JSON-RPC response in: {text}"))
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        self.try_rpc(method, params)
            .await
            .unwrap_or_else(|e| panic!("{method} failed: {e}"))
    }

    /// Call a tool. Ok(payload) on success, Err(payload) when the tool reports an error.
    /// The payload is the tool's text output, parsed as JSON when it is JSON.
    async fn call(&self, tool: &str, args: Value) -> Result<Value, Value> {
        let response = self
            .rpc("tools/call", json!({"name": tool, "arguments": args}))
            .await;
        if let Some(error) = response.get("error") {
            return Err(error.clone());
        }
        let result = &response["result"];
        let text = result["content"]
            .as_array()
            .and_then(|c| c.iter().find_map(|b| b["text"].as_str()))
            .unwrap_or_default();
        let payload = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.into()));
        if result["isError"].as_bool().unwrap_or(false) {
            Err(payload)
        } else {
            Ok(payload)
        }
    }

    /// Call a tool that must succeed.
    async fn ok(&self, tool: &str, args: Value) -> Value {
        match self.call(tool, args.clone()).await {
            Ok(v) => v,
            Err(e) => panic!("{tool}({args}) failed: {e}"),
        }
    }
}

fn suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{}", nanos % 1_000_000_000)
}

fn id_of(v: &Value) -> i64 {
    v["id"].as_i64().unwrap_or_else(|| panic!("no id in {v}"))
}

fn day(offset: i64) -> String {
    (Local::now().date_naive() + ChronoDuration::days(offset)).to_string()
}

#[tokio::test]
#[serial]
async fn e2e_protocol() {
    let mcp = McpServer::start().await;

    // Version negotiation: an older and a current client both get their own version back
    for version in ["2025-03-26", "2025-06-18", "2025-11-25"] {
        let init = mcp
            .rpc(
                "initialize",
                json!({"protocolVersion": version, "capabilities": {},
                       "clientInfo": {"name": "e2e", "version": "1"}}),
            )
            .await;
        assert_eq!(init["result"]["protocolVersion"], version, "{init}");
        assert!(
            init["result"]["capabilities"]["tools"].is_object(),
            "{init}"
        );
        assert!(
            init["result"]["instructions"]
                .as_str()
                .is_some_and(|s| s.contains("READ-ONLY")),
            "{init}"
        );
    }

    // The server reads Tandoor's version at startup and tells clients which one it is.
    // TANDOOR_VERSION (from scripts/start_tandoor.sh) pins the exact one when known.
    let init = mcp
        .rpc(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "e2e", "version": "1"}}),
        )
        .await;
    let instructions = init["result"]["instructions"].as_str().unwrap_or_default();
    let expected = match std::env::var("TANDOOR_VERSION") {
        Ok(v) if !v.is_empty() && v != "unknown" => format!("Connected to Tandoor {v}"),
        _ => "Connected to Tandoor".to_string(),
    };
    assert!(
        instructions.contains(&expected),
        "instructions don't name the Tandoor version ({expected}): {instructions}"
    );

    let list = mcp.rpc("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), EXPECTED_TOOLS, "tool count changed");
    for tool in tools {
        assert!(tool["inputSchema"].is_object(), "no schema: {tool}");
        assert!(
            tool["description"].as_str().is_some_and(|d| !d.is_empty()),
            "no description: {tool}"
        );
    }

    // Unknown tools and bad arguments are errors, not crashes
    assert!(mcp.call("no_such_tool", json!({})).await.is_err());
    assert!(mcp.call("get_meal_plans", json!({})).await.is_err());

    // Any Host header is accepted while MCP_ALLOWED_HOSTS is unset
    let status = mcp
        .http
        .post(&mcp.url)
        .header("Host", "tandoor-mcp.example.com")
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .send()
        .await
        .unwrap()
        .status();
    assert!(
        status.is_success(),
        "Host check rejected a proxy hostname: {status}"
    );
}

#[tokio::test]
#[serial]
async fn e2e_read_only_tools() {
    let mcp = McpServer::start().await;
    let calls = [
        ("search_recipes", json!({"query": "a", "limit": 5})),
        ("search_recipes", json!({"random": true, "limit": 3})),
        ("search_foods", json!({"query": "salt"})),
        ("get_keywords", json!({})),
        ("get_units", json!({})),
        ("get_meal_types", json!({})),
        (
            "get_meal_plans",
            json!({"from_date": day(-7), "to_date": day(7)}),
        ),
        ("get_cook_log", json!({"days_back": 30})),
        ("get_shopping_list", json!({})),
        ("get_shopping_list", json!({"format": "grouped"})),
        ("get_shopping_lists", json!({})),
        ("get_shopping_list_recipes", json!({})),
        ("get_supermarkets", json!({})),
        ("get_supermarket_categories", json!({})),
        ("get_recipe_books", json!({})),
        ("get_recipe_book_entries", json!({})),
        ("get_unit_conversions", json!({})),
        ("find_duplicate_foods", json!({})),
        ("get_inventory", json!({})),
        ("get_inventory", json!({"expiring_within_days": 7})),
        (
            "suggest_from_inventory",
            json!({"days_until_expiry": 7, "mode": "maximum-use"}),
        ),
    ];
    let mut failures = Vec::new();
    for (tool, args) in calls {
        if let Err(e) = mcp.call(tool, args.clone()).await {
            failures.push(format!("{tool}({args}): {e}"));
        }
    }
    assert!(
        failures.is_empty(),
        "read-only tools failed:\n{}",
        failures.join("\n")
    );
}

#[tokio::test]
#[serial]
async fn e2e_recipe_lifecycle() {
    let mcp = McpServer::start().await;
    let s = suffix();
    let name = format!("E2E Lemon Chicken {s}");

    let recipe = mcp
        .ok(
            "create_recipe",
            json!({
                "name": name,
                "description": "End-to-end test recipe",
                "servings": 4,
                "prep_time": 10,
                "cook_time": 25,
                "keywords": [format!("e2e-{s}")],
                "steps": [
                    {"instruction": "Marinate the chicken.", "ingredients": [
                        {"food": format!("e2e chicken thighs {s}"), "amount": 2, "unit": "lb"},
                        {"food": format!("e2e lemon {s}"), "amount": 2},
                        {"food": "salt", "note": "to taste"}
                    ]},
                    {"instruction": "Roast at 425F for 25 minutes.", "time": 25}
                ]
            }),
        )
        .await;
    let recipe_id = id_of(&recipe);

    let details = mcp.ok("get_recipe_details", json!({"id": recipe_id})).await;
    assert_eq!(details["name"], name.as_str(), "{details}");
    let text = details.to_string();
    assert!(
        text.contains(&format!("e2e lemon {s}")),
        "ingredient missing: {details}"
    );
    assert!(text.contains("Roast at 425F"), "step missing: {details}");

    let scaled = mcp
        .ok(
            "get_recipe_details",
            json!({"id": recipe_id, "servings": 8}),
        )
        .await;
    assert!(
        scaled.to_string().contains('4'),
        "scaling lost amounts: {scaled}"
    );

    let found = mcp.ok("search_recipes", json!({"query": name})).await;
    assert!(
        found.to_string().contains(&name),
        "search missed the recipe: {found}"
    );

    let renamed = format!("{name} v2");
    mcp.ok(
        "update_recipe",
        json!({"id": recipe_id, "name": renamed, "servings": 6,
               "add_keywords": [format!("e2e-extra-{s}")],
               "add_steps": [{"instruction": "Rest for 5 minutes."}]}),
    )
    .await;
    let updated = mcp.ok("get_recipe_details", json!({"id": recipe_id})).await;
    assert_eq!(updated["name"], renamed.as_str(), "{updated}");
    assert!(
        updated.to_string().contains("Rest for 5 minutes"),
        "{updated}"
    );
    assert!(
        updated.to_string().contains(&format!("e2e-extra-{s}")),
        "{updated}"
    );

    // Recipe books
    let book = mcp
        .ok(
            "create_recipe_book",
            json!({"name": format!("E2E Book {s}")}),
        )
        .await;
    let book_id = id_of(&book);
    let entry = mcp
        .ok(
            "add_to_recipe_book",
            json!({"recipe": recipe_id, "recipe_book": book_id}),
        )
        .await;
    let entry_id = entry["entry_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("no entry_id: {entry}"));
    let entries = mcp
        .ok("get_recipe_book_entries", json!({"book_id": book_id}))
        .await;
    assert!(entries.to_string().contains(&renamed), "{entries}");
    mcp.ok(
        "update_recipe_book",
        json!({"id": book_id, "description": "updated by e2e"}),
    )
    .await;
    mcp.ok("remove_from_recipe_book", json!({"id": entry_id}))
        .await;
    mcp.ok("delete_recipe_book", json!({"id": book_id})).await;

    // Cook log
    let log = mcp
        .ok(
            "log_cooked_recipe",
            json!({"recipe_id": recipe_id, "servings": 4, "rating": 5, "comment": format!("e2e {s}")}),
        )
        .await;
    assert_eq!(log["recipe_id"], recipe_id, "{log}");
    let history = mcp
        .ok(
            "get_cook_log",
            json!({"recipe_id": recipe_id, "days_back": 1}),
        )
        .await;
    assert!(
        history.to_string().contains(&format!("e2e {s}")),
        "{history}"
    );

    mcp.ok("delete_recipe", json!({"id": recipe_id})).await;
    assert!(
        mcp.call("get_recipe_details", json!({"id": recipe_id}))
            .await
            .is_err(),
        "recipe still there after delete"
    );
}

#[tokio::test]
#[serial]
async fn e2e_meal_plan_and_shopping() {
    let mcp = McpServer::start().await;
    let s = suffix();

    let meal_type = mcp
        .ok(
            "create_meal_type",
            json!({"name": format!("E2E Dinner {s}"), "time": "18:30", "color": "#3366cc"}),
        )
        .await;
    let meal_type_id = id_of(&meal_type);

    let recipe = mcp
        .ok(
            "create_recipe",
            json!({"name": format!("E2E Plan Recipe {s}"), "servings": 2, "steps": [
                {"instruction": "Cook.", "ingredients": [
                    {"food": format!("e2e rice {s}"), "amount": 1, "unit": "cup"},
                    {"food": format!("e2e broth {s}"), "amount": 2, "unit": "cup"}
                ]}
            ]}),
        )
        .await;
    let recipe_id = id_of(&recipe);

    // A plan without shopping, then one that puts its ingredients on the list
    let quiet = mcp
        .ok(
            "create_meal_plan",
            json!({"recipe_id": recipe_id, "date": day(1), "meal_type": meal_type_id,
                   "servings": 2, "add_to_shopping_list": false}),
        )
        .await;
    let quiet_id = id_of(&quiet);
    let plan = mcp
        .ok(
            "create_meal_plan",
            json!({"recipe_id": recipe_id, "date": day(2), "end_date": day(3),
                   "meal_type": meal_type_id, "servings": 4, "note": format!("e2e {s}"),
                   "add_to_shopping_list": true}),
        )
        .await;
    let plan_id = id_of(&plan);

    let plans = mcp
        .ok(
            "get_meal_plans",
            json!({"from_date": day(0), "to_date": day(4)}),
        )
        .await;
    let listed = |id: i64| {
        plans["meal_plans"]
            .as_array()
            .and_then(|a| a.iter().find(|p| p["id"] == id).cloned())
            .unwrap_or_else(|| panic!("plan {id} not listed: {plans}"))
    };
    assert_eq!(listed(plan_id)["on_shopping_list"], true);
    assert_eq!(listed(quiet_id)["on_shopping_list"], false);
    assert_eq!(listed(plan_id)["meal_type_id"], meal_type_id);

    let on_list = mcp.ok("get_shopping_list", json!({})).await;
    assert!(
        on_list.to_string().contains(&format!("e2e rice {s}")),
        "{on_list}"
    );

    // Updating the plan keeps its shopping entries in step
    mcp.ok(
        "update_meal_plan",
        json!({"id": plan_id, "servings": 6, "note": "more people"}),
    )
    .await;

    // Adding the date range skips the plan already on the list and links the quiet one
    let added = mcp
        .ok(
            "add_meal_plan_to_shopping_list",
            json!({"from_date": day(1), "to_date": day(3)}),
        )
        .await;
    assert!(!added.to_string().is_empty());
    let plans = mcp
        .ok(
            "get_meal_plans",
            json!({"from_date": day(0), "to_date": day(4)}),
        )
        .await;
    assert!(
        plans.to_string().contains("\"on_shopping_list\":true"),
        "{plans}"
    );

    let recipes = mcp.ok("get_shopping_list_recipes", json!({})).await;
    assert!(
        recipes
            .to_string()
            .contains(&format!("E2E Plan Recipe {s}")),
        "{recipes}"
    );

    // Recipe straight to the list (no plan), then adjust and remove it
    mcp.ok(
        "add_recipe_to_shopping_list",
        json!({"recipe_id": recipe_id, "servings": 3}),
    )
    .await;

    for id in [plan_id, quiet_id] {
        mcp.ok("delete_meal_plan", json!({"id": id})).await;
    }
    // The direct add is still on the list: change its servings, then remove it
    let group = format!("E2E Plan Recipe {s}");
    mcp.ok(
        "update_shopping_list_recipe",
        json!({"recipe": group, "servings": 5}),
    )
    .await;
    mcp.ok("remove_recipe_from_shopping_list", json!({"recipe": group}))
        .await;
    let left = mcp.ok("get_shopping_list", json!({})).await;
    assert!(
        !left.to_string().contains(&format!("e2e rice {s}")),
        "recipe items left on the list: {left}"
    );
    mcp.ok("delete_recipe", json!({"id": recipe_id})).await;
}

#[tokio::test]
#[serial]
async fn e2e_shopping_items_and_stores() {
    let mcp = McpServer::start().await;
    let s = suffix();
    let list_name = format!("E2E Store {s}");
    let lemons = format!("e2e lemons {s}");
    let thighs = format!("e2e chicken thighs {s}");

    mcp.ok("create_shopping_list", json!({"name": list_name}))
        .await;
    mcp.ok(
        "update_shopping_list",
        json!({"shopping_list": list_name, "description": "e2e"}),
    )
    .await;

    mcp.ok(
        "add_to_shopping_list",
        json!({"items": [format!("3 {lemons}"), {"food": thighs, "amount": 2, "unit": "lb"}],
               "shopping_list": list_name}),
    )
    .await;
    let list = mcp
        .ok("get_shopping_list", json!({"shopping_list": list_name}))
        .await;
    let text = list.to_string();
    assert!(text.contains(&lemons) && text.contains(&thighs), "{list}");

    mcp.ok(
        "update_shopping_list_item",
        json!({"item": thighs, "amount": 3}),
    )
    .await;
    mcp.ok("check_shopping_items", json!({"items": [lemons]}))
        .await;
    let grouped = mcp
        .ok("get_shopping_list", json!({"format": "grouped"}))
        .await;
    assert!(grouped.to_string().contains(&lemons), "{grouped}");
    mcp.ok(
        "check_shopping_items",
        json!({"items": [lemons], "checked": false}),
    )
    .await;
    mcp.ok(
        "remove_from_shopping_list",
        json!({"items": [lemons, thighs]}),
    )
    .await;
    let list = mcp.ok("get_shopping_list", json!({})).await;
    assert!(
        !list.to_string().contains(&thighs),
        "item not removed: {list}"
    );
    mcp.ok("clear_shopping_list", json!({})).await;
    mcp.ok("delete_shopping_list", json!({"shopping_list": list_name}))
        .await;

    // Supermarkets, categories and putting foods in an aisle
    let produce = format!("E2E Produce {s}");
    let dairy = format!("E2E Dairy {s}");
    let store = format!("E2E Market {s}");
    mcp.ok("create_supermarket_category", json!({"name": produce}))
        .await;
    mcp.ok("create_supermarket_category", json!({"name": dairy}))
        .await;
    mcp.ok(
        "create_supermarket",
        json!({"name": store, "category_order": [produce, dairy]}),
    )
    .await;
    let stores = mcp.ok("get_supermarkets", json!({"query": store})).await;
    assert!(stores.to_string().contains(&produce), "{stores}");
    mcp.ok(
        "update_supermarket",
        json!({"supermarket": store, "category_order": [dairy, produce]}),
    )
    .await;
    mcp.ok(
        "set_food_category",
        json!({"foods": [lemons], "category": produce}),
    )
    .await;
    mcp.ok(
        "update_supermarket_category",
        json!({"category": dairy, "description": "e2e"}),
    )
    .await;
    mcp.ok("delete_supermarket", json!({"supermarket": store}))
        .await;
    mcp.ok("delete_supermarket_category", json!({"category": produce}))
        .await;
    mcp.ok("delete_supermarket_category", json!({"category": dairy}))
        .await;

    // Food helpers
    let foods = mcp.ok("search_foods", json!({"query": lemons})).await;
    let food_id = foods["foods"]
        .as_array()
        .and_then(|a| a.first())
        .map(id_of)
        .unwrap_or_else(|| panic!("food not found: {foods}"));
    mcp.ok(
        "update_food_plural",
        json!({"food_id": food_id, "plural_name": format!("{lemons}es")}),
    )
    .await;
}

/// Direct Tandoor API access for test fixtures the MCP tools don't manage
/// (inventory locations). Returns None when the endpoint doesn't exist: older Tandoor
/// answers 404, or (2.5 and before) redirects unknown API paths to the login page.
async fn tandoor_api(method: reqwest::Method, path: &str, body: Option<Value>) -> Option<Value> {
    let base =
        std::env::var("TANDOOR_BASE_URL").unwrap_or_else(|_| "http://localhost:8080".to_string());
    let token = std::env::var("TANDOOR_AUTH_TOKEN").expect("TANDOOR_AUTH_TOKEN");
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut request = http
        .request(method, format!("{}/api/{path}", base.trim_end_matches('/')))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("Tandoor API request");
    if response.status() == reqwest::StatusCode::NOT_FOUND || response.status().is_redirection() {
        return None;
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    assert!(status.is_success(), "Tandoor API {path}: {status} {text}");
    Some(serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Assert that an update_pantry result applied every item.
fn assert_pantry_ok(result: &Value) {
    assert!(
        result["errors"].as_array().is_none_or(|e| e.is_empty()),
        "update_pantry reported errors: {result}"
    );
}

#[tokio::test]
#[serial]
async fn e2e_pantry_and_inventory() {
    let mcp = McpServer::start().await;
    let s = suffix();
    let food = format!("e2e chicken breast {s}");

    // A plain on-hand flag works on every Tandoor version
    let flagged = mcp
        .ok(
            "update_pantry",
            json!({"items": [{"food": food}], "create_missing": true}),
        )
        .await;
    assert_pantry_ok(&flagged);
    let on_hand = mcp.ok("get_inventory", json!({"food": food})).await;
    assert!(on_hand.to_string().contains(&food), "{on_hand}");

    // Quantities, locations and expiry need Tandoor's inventory API (newer versions).
    let inventory_api = tandoor_api(reqwest::Method::GET, "inventory-location/", None).await;
    // A fresh space has no locations, so make one in the test user's household.
    let location = format!("E2E Freezer {s}");
    let household = tandoor_api(reqwest::Method::GET, "household/", None)
        .await
        .and_then(|h| {
            h["results"]
                .as_array()
                .or(h.as_array())
                .and_then(|a| a.first())
                .and_then(|h| h["id"].as_i64())
        });
    let created = match household.filter(|_| inventory_api.is_some()) {
        Some(household_id) => {
            tandoor_api(
                reqwest::Method::POST,
                "inventory-location/",
                // 2.7 takes `household_id`, 2.6 takes `household`
                Some(json!({"name": location, "is_freezer": true,
                            "household": household_id, "household_id": household_id})),
            )
            .await
        }
        None => None,
    };
    assert!(
        inventory_api.is_none() || created.is_some(),
        "Tandoor has the inventory API but no household to create a test location in"
    );
    if created.is_some() {
        let updated = mcp
            .ok(
                "update_pantry",
                json!({"items": [{"food": food, "amount": 7, "unit": "lb", "location": location,
                                  "expires": day(3), "note": "e2e"}]}),
            )
            .await;
        assert_pantry_ok(&updated);

        let inventory = mcp.ok("get_inventory", json!({"location": location})).await;
        let item = inventory["items"]
            .as_array()
            .and_then(|a| a.iter().find(|i| i.to_string().contains(&food)).cloned())
            .unwrap_or_else(|| panic!("no inventory entry: {inventory}"));
        assert!(item.to_string().contains('7'), "amount lost: {item}");

        let soon = mcp
            .ok("get_inventory", json!({"expiring_within_days": 5}))
            .await;
        assert!(
            soon.to_string().contains(&food),
            "expiring filter missed it: {soon}"
        );
        let later = mcp
            .ok("get_inventory", json!({"expiring_within_days": 1}))
            .await;
        assert!(
            !later.to_string().contains(&food),
            "expiring filter too wide: {later}"
        );

        let added = mcp
            .ok(
                "update_pantry",
                json!({"items": [{"food": food, "amount": 2, "unit": "lb", "add": true}]}),
            )
            .await;
        assert_pantry_ok(&added);
        let after = mcp.ok("get_inventory", json!({"food": food})).await;
        assert!(
            after.to_string().contains('9'),
            "add did not sum to 9: {after}"
        );

        mcp.ok(
            "suggest_from_inventory",
            json!({"days_until_expiry": 7, "mode": "expiring"}),
        )
        .await;
    }

    if inventory_api.is_none() {
        // Older Tandoor: no quantities. get_inventory says so, and an amount falls back
        // to the on-hand flag instead of failing
        let inventory = mcp.ok("get_inventory", json!({})).await;
        assert_eq!(inventory["supported"], false, "{inventory}");
        let with_amount = mcp
            .ok(
                "update_pantry",
                json!({"items": [{"food": food, "amount": 7, "unit": "lb"}]}),
            )
            .await;
        assert_pantry_ok(&with_amount);
        assert!(
            with_amount.to_string().contains("no inventory API"),
            "{with_amount}"
        );
    }

    let removed = mcp
        .ok(
            "update_pantry",
            json!({"items": [{"food": food, "available": false}]}),
        )
        .await;
    assert_pantry_ok(&removed);
    let gone = mcp.ok("get_inventory", json!({"food": food})).await;
    assert!(!gone.to_string().contains(&food), "still on hand: {gone}");

    if let Some(loc) = created {
        let id = loc["id"].as_i64().expect("location id");
        tandoor_api(
            reqwest::Method::DELETE,
            &format!("inventory-location/{id}/"),
            None,
        )
        .await;
    }
}
