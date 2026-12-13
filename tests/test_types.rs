//! Unit tests for type deserialization.
//!
//! These tests run without a live Tandoor instance. They verify that the types
//! correctly handle the API response shapes we've observed in the wild, including
//! the `created_by` field that ships as a full user object rather than an integer.

use mcp_tandoor::client::{
    CookLog, InventoryEntry, InventoryLocation, MealPlan, MealType, PaginatedResponse, Recipe,
};

// ── Recipe deserialization ────────────────────────────────────────────────────

#[test]
fn recipe_created_by_as_user_object() {
    let json = r#"{
        "id": 1,
        "name": "Test Recipe",
        "created_at": "2024-01-01T00:00:00Z",
        "updated_at": "2024-01-01T00:00:00Z",
        "internal": false,
        "created_by": {
            "id": 1,
            "username": "admin",
            "first_name": "Admin",
            "last_name": "",
            "display_name": "Admin",
            "is_staff": true,
            "is_superuser": true,
            "is_active": true
        }
    }"#;

    let recipe: Recipe = serde_json::from_str(json).expect("should deserialize with user object");
    assert_eq!(recipe.id, 1);
    assert_eq!(recipe.name, "Test Recipe");
    assert!(recipe.created_by.is_some());
}

#[test]
fn recipe_created_by_as_integer() {
    let json = r#"{
        "id": 2,
        "name": "Another Recipe",
        "created_at": "2024-01-01T00:00:00Z",
        "updated_at": "2024-01-01T00:00:00Z",
        "internal": false,
        "created_by": 42
    }"#;

    let recipe: Recipe = serde_json::from_str(json).expect("should deserialize with integer");
    assert_eq!(recipe.id, 2);
    assert!(recipe.created_by.is_some());
}

#[test]
fn recipe_created_by_as_null() {
    let json = r#"{
        "id": 3,
        "name": "Null Creator Recipe",
        "created_at": "2024-01-01T00:00:00Z",
        "updated_at": "2024-01-01T00:00:00Z",
        "internal": false,
        "created_by": null
    }"#;

    let recipe: Recipe = serde_json::from_str(json).expect("should deserialize with null");
    assert_eq!(recipe.id, 3);
    assert!(recipe.created_by.is_none());
}

#[test]
fn recipe_created_by_absent() {
    let json = r#"{
        "id": 4,
        "name": "No Creator Field",
        "created_at": "2024-01-01T00:00:00Z",
        "updated_at": "2024-01-01T00:00:00Z",
        "internal": false
    }"#;

    let recipe: Recipe = serde_json::from_str(json).expect("should deserialize without field");
    assert_eq!(recipe.id, 4);
    assert!(recipe.created_by.is_none());
}

// ── Keyword deserialization ───────────────────────────────────────────────────

#[test]
fn keyword_with_label_field() {
    // Some Tandoor endpoints return "label" instead of "name"
    let json = r#"{"id": 1, "label": "dinner"}"#;
    let kw: mcp_tandoor::client::Keyword =
        serde_json::from_str(json).expect("should deserialize label as name");
    assert_eq!(kw.name, "dinner");
}

#[test]
fn keyword_with_name_field() {
    let json = r#"{"id": 2, "name": "breakfast"}"#;
    let kw: mcp_tandoor::client::Keyword =
        serde_json::from_str(json).expect("should deserialize name field");
    assert_eq!(kw.name, "breakfast");
}

// ── PaginatedResponse deserialization ────────────────────────────────────────

#[test]
fn paginated_response_with_recipes() {
    let json = r#"{
        "count": 2,
        "next": null,
        "previous": null,
        "results": [
            {
                "id": 1,
                "name": "Pasta",
                "created_at": "2024-01-01T00:00:00Z",
                "updated_at": "2024-01-01T00:00:00Z",
                "internal": false,
                "created_by": {"id": 1, "username": "admin", "first_name": "", "last_name": "", "display_name": "admin", "is_staff": true, "is_superuser": false, "is_active": true}
            },
            {
                "id": 2,
                "name": "Soup",
                "created_at": "2024-01-01T00:00:00Z",
                "updated_at": "2024-01-01T00:00:00Z",
                "internal": false
            }
        ]
    }"#;

    let resp: PaginatedResponse<Recipe> =
        serde_json::from_str(json).expect("should deserialize paginated response");
    assert_eq!(resp.count, 2);
    assert_eq!(resp.results.len(), 2);
    assert_eq!(resp.results[0].name, "Pasta");
    assert_eq!(resp.results[1].name, "Soup");
}

// ── Auth token handling ───────────────────────────────────────────────────────

#[test]
fn auth_token_deserialization() {
    let json = r#"{"token": "tda_00000000_0000_0000_0000_000000000000"}"#;
    let token: mcp_tandoor::client::AuthToken =
        serde_json::from_str(json).expect("should deserialize auth token");
    assert_eq!(token.token, "tda_00000000_0000_0000_0000_000000000000");
}

#[test]
fn tandoor_client_set_token_marks_authenticated() {
    let mut client = mcp_tandoor::TandoorClient::new("http://localhost:8080".to_string());
    assert!(!client.is_authenticated());
    client.set_token("tda_test_token".to_string());
    assert!(client.is_authenticated());
    assert_eq!(client.get_token(), Some("tda_test_token"));
}

// ── MealType deserialization ──────────────────────────────────────────────────

#[test]
fn meal_type_current_tandoor_shape() {
    // Current Tandoor omits `default` and may return a null `color`
    let json = r##"{
        "count": 2,
        "next": null,
        "previous": null,
        "results": [
            {"id": 1, "name": "Breakfast", "order": 0, "time": "08:00:00", "color": "#ffc107", "created_by": 1},
            {"id": 2, "name": "Dinner", "order": 2, "time": null, "color": null, "created_by": 1}
        ]
    }"##;

    let page: PaginatedResponse<MealType> =
        serde_json::from_str(json).expect("should deserialize current meal-type response");
    assert_eq!(page.results.len(), 2);
    assert_eq!(page.results[0].time.as_deref(), Some("08:00:00"));
    assert_eq!(page.results[1].color, None);
    assert!(!page.results[1].default);
}

// ── MealPlan deserialization ──────────────────────────────────────────────────

#[test]
fn meal_plan_current_tandoor_shape() {
    // Captured from Tandoor's /api/meal-plan/: decimal servings, from_date/to_date
    // datetimes, and no date/created/updated fields
    let json = r#"{
        "id": 1, "title": "",
        "recipe": {"id": 1, "name": "Spaghetti", "description": null, "image": null, "keywords": [],
            "working_time": 0, "waiting_time": 0,
            "created_by": {"id": 1, "username": "admin", "first_name": "", "last_name": "",
                "display_name": "admin", "is_staff": true, "is_superuser": true, "is_active": true},
            "created_at": "2026-10-14T14:59:58.036237-04:00", "updated_at": "2026-10-14T14:59:58.039789-04:00",
            "internal": false, "private": false, "servings": 1, "servings_text": "", "rating": null,
            "last_cooked": null, "new": true},
        "servings": 6.0, "note": "", "note_markdown": "",
        "from_date": "2026-10-19T12:00:00-04:00", "to_date": "2026-10-20T12:00:00-04:00",
        "meal_type": {"id": 1, "name": "Dinner", "order": 0, "time": null, "color": null, "created_by": 1},
        "created_by": 1, "recipe_name": "Spaghetti", "meal_type_name": "Dinner", "shopping": false
    }"#;

    let plan: MealPlan = serde_json::from_str(json).expect("should deserialize current meal plan");
    assert_eq!(plan.servings, 6.0);
    assert_eq!(plan.date().to_string(), "2026-10-19");
    assert_eq!(
        plan.end_date().map(|d| d.to_string()).as_deref(),
        Some("2026-10-20")
    );
    assert_eq!(plan.recipe.map(|r| r.name).as_deref(), Some("Spaghetti"));
}

#[test]
fn create_meal_plan_request_omits_unset_fields() {
    // Tandoor rejects null title/note with "This field may not be null."
    let request = mcp_tandoor::client::types::CreateMealPlanRequest {
        recipe: Some(31),
        title: None,
        servings: 6.0,
        from_date: chrono::NaiveDate::from_ymd_opt(2026, 10, 19).unwrap(),
        to_date: chrono::NaiveDate::from_ymd_opt(2026, 10, 19).unwrap(),
        meal_type: 1,
        note: None,
        addshopping: true,
    };
    let body = serde_json::to_value(&request).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "recipe": 31, "servings": 6.0, "from_date": "2026-10-19",
            "to_date": "2026-10-19", "meal_type": 1, "addshopping": true
        })
    );
}

// ── CookLog deserialization ───────────────────────────────────────────────────

#[test]
fn cook_log_current_tandoor_shape() {
    // Current Tandoor sends the recipe as an ID and the timestamp as created_at
    let json = r#"{"id": 2, "recipe": 1, "servings": 2, "rating": 4, "comment": "tasty",
        "created_by": {"id": 1, "username": "admin"},
        "created_at": "2026-10-14T15:26:00.776588-04:00", "updated_at": "2026-10-14T15:26:00.776717-04:00"}"#;
    let log: CookLog = serde_json::from_str(json).expect("should deserialize current cook log");
    assert_eq!(log.recipe_id(), Some(1));
    assert_eq!(log.recipe_name(), None);
    assert_eq!(log.date(), "2026-10-14");
}

#[test]
fn cook_log_nested_recipe_shape() {
    let json = r#"{"id": 1, "recipe": {"id": 7, "name": "Soup"}, "servings": null,
        "created": "2026-01-02T03:04:05Z"}"#;
    let log: CookLog = serde_json::from_str(json).expect("should deserialize older cook log");
    assert_eq!(log.recipe_id(), Some(7));
    assert_eq!(log.recipe_name(), Some("Soup"));
    assert_eq!(log.servings, None);
}

#[test]
fn cook_log_decimal_servings() {
    // Tandoor 2.7 sends servings as a decimal
    let json = r#"{"id": 1, "recipe": 1, "servings": 4.0, "rating": 4, "comment": null,
        "created_at": "2026-09-14T18:06:43.799000-04:00"}"#;
    let log: CookLog = serde_json::from_str(json).expect("should deserialize");
    assert_eq!(log.servings, Some(4.0));
    assert_eq!(log.date(), "2026-09-14");
}

// ── Inventory (Pantry) deserialization ────────────────────────────────────────

#[test]
fn inventory_entry_current_tandoor_shape() {
    // Trimmed from a live /api/inventory-entry/ response: nested location/household,
    // full food and unit objects, null expires and note
    let json = r##"{
        "id": 1,
        "inventory_location": {"id": 1, "name": "Pantry", "is_freezer": false,
            "household": {"id": 1, "name": "Fischer",
                "created_at": "2026-10-13T17:08:55.135319-06:00",
                "updated_at": "2026-10-14T16:42:03.859501-06:00"}},
        "sub_location": "Produce",
        "code": "1",
        "food": {"id": 776, "name": "garlic", "plural_name": null, "description": "",
            "food_onhand": true, "properties": [], "supermarket_category": {"id": 19, "name": "Produce"}},
        "unit": {"id": 91, "name": "head", "plural_name": "heads", "description": null,
            "base_unit": null, "open_data_slug": null},
        "amount": 1.0,
        "expires": null,
        "note": null,
        "label": "#1 - 1.00 (head) garlic",
        "created_at": "2026-10-14T16:41:16.950042-06:00",
        "created_by": 1
    }"##;
    let entry: InventoryEntry = serde_json::from_str(json).expect("should deserialize entry");
    assert_eq!(entry.id, 1);
    assert_eq!(entry.food_id(), Some(776));
    assert_eq!(entry.location_name(), "Pantry");
    assert_eq!(entry.unit.as_ref().unwrap().name, "head");
    assert_eq!(entry.amount, 1.0);
    assert_eq!(entry.expires, None);
    assert_eq!(entry.sub_location.as_deref(), Some("Produce"));
    assert_eq!(
        entry.inventory_location.unwrap().household.unwrap().name,
        "Fischer"
    );
}

#[test]
fn inventory_entry_string_amount_and_expiry() {
    let json = r#"{"id": 2, "inventory_location": {"id": 3, "name": "Freezer", "is_freezer": true,
        "household": {"id": 1, "name": "Fischer"}}, "sub_location": null,
        "food": {"id": 5, "name": "peas"}, "unit": {"id": 1, "name": "bag"},
        "amount": "2.50", "expires": "2027-01-01", "note": "back left"}"#;
    let entry: InventoryEntry = serde_json::from_str(json).expect("should deserialize entry");
    assert_eq!(entry.amount, 2.5);
    assert_eq!(entry.expires.as_deref(), Some("2027-01-01"));
    assert!(entry.inventory_location.unwrap().is_freezer);
}

#[test]
fn inventory_location_shape() {
    let json = r#"{"id": 2, "name": "Fridge", "is_freezer": false,
        "household": {"id": 1, "name": "Fischer", "created_at": "2026-10-13T17:08:55.135319-06:00",
            "updated_at": "2026-10-14T16:41:02.465340-06:00"}}"#;
    let location: InventoryLocation = serde_json::from_str(json).expect("should deserialize");
    assert_eq!(location.name, "Fridge");
    assert!(!location.is_freezer);
    assert_eq!(location.household.unwrap().id, 1);
}
