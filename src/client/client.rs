//! HTTP client implementation for the Tandoor API.

use crate::client::{auth::TandoorAuth, types::*};
use anyhow::Result;
use reqwest::Client;

/// Turn a non-2xx response into an error that carries Tandoor's response body,
/// so validation details (e.g. `{"from_date": ["This field is required."]}`)
/// reach the MCP client instead of a bare "400 Bad Request".
async fn error_for_status(response: reqwest::Response, context: &str) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let body = body.trim();
    // Server errors come back as an HTML page, which is noise to an MCP client
    if body.is_empty() || body.starts_with('<') {
        anyhow::bail!("{context}: {status}");
    }
    const MAX_BODY: usize = 1000;
    match body.char_indices().nth(MAX_BODY) {
        Some((cut, _)) => anyhow::bail!("{context}: {status} - {}…", &body[..cut]),
        None => anyhow::bail!("{context}: {status} - {body}"),
    }
}

/// Tandoor applies its meal-plan date filter (default: a window around today) to
/// the detail endpoint too, so plans outside it 404 on update and delete unless an
/// explicit range is given.
const MEAL_PLAN_ANY_DATE: &str = "from_date=1900-01-01&to_date=9999-12-31";

/// # Tandoor HTTP Client
///
/// A comprehensive HTTP client for interacting with the Tandoor recipe management API.
/// Handles authentication, recipes, shopping lists, meal planning, and more.
///
/// ## Features
///
/// - **OAuth2 Authentication**: Handles Tandoor's token-based authentication
/// - **Recipe Management**: Search, create, retrieve, and manage recipes
/// - **Shopping Lists**: Add items, manage lists, check off completed items
/// - **Meal Planning**: Plan meals and add ingredients to shopping lists
/// - **Food Search**: Find foods and ingredients in the database
/// - **Import Support**: Import recipes from URLs
/// - **Rate Limit Handling**: Works with Tandoor's authentication limits
///
/// ## Example
///
/// ```no_run
/// use mcp_tandoor::client::TandoorClient;
///
/// # async fn example() -> anyhow::Result<()> {
/// let mut client = TandoorClient::new("http://localhost:8080".to_string());
///
/// // Authenticate
/// client.authenticate("username".to_string(), "password".to_string()).await?;
///
/// // Search recipes: query and limit, then keyword, food, cooking-time, rating and random filters
/// let recipes = client
///     .search_recipes(Some("pasta"), Some(10), None, None, None, None, None)
///     .await?;
///
/// // Get recipe details
/// if let Some(recipe) = recipes.results.first() {
///     let details = client.get_recipe(recipe.id).await?;
///     println!("Recipe: {}", details.name);
/// }
/// # Ok(())
/// # }
/// ```
pub struct TandoorClient {
    /// Base URL of the Tandoor server
    base_url: String,
    /// HTTP client for making requests
    client: Client,
    /// Authentication handler
    auth: TandoorAuth,
}

impl TandoorClient {
    pub fn new(base_url: String) -> Self {
        Self {
            client: Client::new(),
            auth: TandoorAuth::new(base_url.clone()),
            base_url,
        }
    }

    pub async fn authenticate(&mut self, username: String, password: String) -> Result<()> {
        self.auth.authenticate(username, password).await
    }

    pub fn is_authenticated(&self) -> bool {
        self.auth.is_authenticated()
    }

    pub fn get_token_preview(&self) -> Option<String> {
        self.auth
            .get_token()
            .map(|t| format!("{}...", &t[..t.len().min(10)]))
    }

    pub fn set_token(&mut self, token: String) {
        self.auth.set_token(token);
    }

    pub fn get_token(&self) -> Option<&str> {
        self.auth.get_token()
    }

    fn get_auth_header(&self) -> Result<String> {
        match self.auth.get_token() {
            Some(token) => {
                tracing::trace!(
                    "Using authentication token: {}...",
                    &token[..token.len().min(10)]
                );
                // Tandoor uses OAuth2 access tokens with Bearer authentication
                Ok(format!("Bearer {token}"))
            }
            None => {
                tracing::warn!("Attempted to make authenticated request without valid token - server will handle re-authentication if credentials are available");
                anyhow::bail!("Not authenticated - please verify credentials and re-authenticate")
            }
        }
    }

    // Recipe operations
    /// Fetches a further page of recipe search results (a `next` URL from Tandoor).
    pub async fn get_recipe_page(&self, url: &str) -> Result<PaginatedResponse<Recipe>> {
        let auth_header = self.get_auth_header()?;
        let response = self
            .client
            .get(url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to search recipes: {status} - {error_body}");
        }
        Ok(response.json().await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search_recipes(
        &self,
        query: Option<&str>,
        limit: Option<i32>,
        keywords: Option<&[i64]>,
        foods: Option<&[i64]>,
        max_cooking_time: Option<i64>,
        min_rating: Option<i64>,
        random: Option<bool>,
    ) -> Result<PaginatedResponse<Recipe>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/recipe/", self.base_url);

        let mut params = vec![];
        if let Some(q) = query {
            params.push(format!("query={}", urlencoding::encode(q)));
        }
        if let Some(l) = limit {
            params.push(format!("page_size={l}"));
        }
        if let Some(kws) = keywords {
            for kw in kws {
                params.push(format!("keywords_or={kw}"));
            }
        }
        if let Some(fs) = foods {
            for f in fs {
                params.push(format!("foods_or={f}"));
            }
        }
        if let Some(t) = max_cooking_time {
            params.push(format!("cooking_time={t}"));
        }
        if let Some(r) = min_rating {
            params.push(format!("rating={r}"));
        }
        if let Some(true) = random {
            params.push("random=true".to_string());
        }

        if !params.is_empty() {
            url.push('?');
            url.push_str(&params.join("&"));
        }

        tracing::debug!("Searching recipes with URL: {}", url);
        tracing::trace!("Search parameters - query: {:?}, limit: {:?}", query, limit);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error searching recipes: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Recipe search response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to search recipes with status {}: {}",
                status,
                error_body
            );
            anyhow::bail!("Failed to search recipes: {status} - {error_body}");
        }

        let recipes = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse recipe search response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::debug!("Recipe search successful");
        Ok(recipes)
    }

    pub async fn get_recipe(&self, id: i32) -> Result<Recipe> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe/{}/", self.base_url, id);

        tracing::debug!("Getting recipe details for ID: {}", id);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting recipe {}: {}", id, e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Get recipe response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to get recipe {} with status {}: {}",
                id,
                status,
                error_body
            );

            match status.as_u16() {
                404 => anyhow::bail!("Recipe with ID {id} not found"),
                403 => anyhow::bail!("Access denied to recipe {id}"),
                _ => anyhow::bail!("Failed to get recipe: {status} - {error_body}"),
            }
        }

        let recipe = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse recipe response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::debug!("Successfully retrieved recipe: {}", id);
        Ok(recipe)
    }

    pub async fn create_recipe(&self, request: CreateRecipeRequest) -> Result<Recipe> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe/", self.base_url);

        tracing::debug!("Creating new recipe: {}", request.name);
        tracing::trace!(
            "Recipe details: servings={:?}, working_time={:?}, waiting_time={:?}",
            request.servings,
            request.working_time,
            request.waiting_time
        );

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error creating recipe: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Create recipe response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to create recipe '{}' with status {}: {}",
                request.name,
                status,
                error_body
            );
            anyhow::bail!("Failed to create recipe: {status} - {error_body}");
        }

        let recipe: Recipe = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse create recipe response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::info!(
            "Successfully created recipe '{}' with ID: {}",
            request.name,
            recipe.id
        );
        Ok(recipe)
    }

    // Food operations
    pub async fn search_foods(
        &self,
        query: &str,
        limit: Option<i32>,
    ) -> Result<PaginatedResponse<Food>> {
        self.search_foods_page(query, limit, None).await
    }

    pub async fn search_foods_page(
        &self,
        query: &str,
        limit: Option<i32>,
        page: Option<u32>,
    ) -> Result<PaginatedResponse<Food>> {
        anyhow::ensure!(page != Some(0), "Page must be at least 1");
        let auth_header = self.get_auth_header()?;
        let mut url = format!(
            "{}/api/food/?query={}",
            self.base_url,
            urlencoding::encode(query)
        );

        if let Some(l) = limit {
            url.push_str(&format!("&page_size={l}"));
        }
        if let Some(page) = page {
            url.push_str(&format!("&page={page}"));
        }

        tracing::debug!(
            "Searching foods with query: '{}', limit: {:?}",
            query,
            limit
        );

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error searching foods: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Food search response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to search foods '{}' with status {}: {}",
                query,
                status,
                error_body
            );
            anyhow::bail!("Failed to search foods: {status} - {error_body}");
        }

        let foods: PaginatedResponse<Food> = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse food search response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::debug!("Food search successful, found {} results", foods.count);
        Ok(foods)
    }

    /// Create a food. Tandoor returns the existing food unchanged if one with the same
    /// name or plural name already exists, so callers should verify `food_onhand`.
    pub async fn create_food(&self, request: NewFoodRequest) -> Result<Food> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/food/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to create food: {status} - {error_body}");
        }
        let food = response.json().await?;
        Ok(food)
    }

    pub async fn get_food(&self, id: i32) -> Result<Food> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/food/{}/", self.base_url, id);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to get food {id}: {status} - {error_body}");
        }
        let food = response.json().await?;
        Ok(food)
    }

    /// Every food in the space, following pagination.
    pub async fn list_all_foods(&self) -> Result<Vec<Food>> {
        let auth_header = self.get_auth_header()?;
        let mut url = Some(format!("{}/api/food/?page_size=100", self.base_url));
        let mut foods = Vec::new();

        while let Some(page_url) = url {
            let response = self
                .client
                .get(&page_url)
                .header("Authorization", &auth_header)
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

            let status = response.status();
            if !status.is_success() {
                let error_body = response.text().await.unwrap_or_default();
                anyhow::bail!("Failed to list foods: {status} - {error_body}");
            }
            let page: PaginatedResponse<Food> = response.json().await?;
            foods.extend(page.results);
            url = page.next;
        }
        Ok(foods)
    }

    /// Merge `source` into `target`: every recipe, shopping entry, etc. that used the
    /// source food is moved to the target, and the source food is deleted.
    pub async fn merge_food(&self, source: i32, target: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/food/{}/merge/{}/", self.base_url, source, target);

        let response = self
            .client
            .put(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to merge foods: {status} - {error_body}");
        }
        Ok(())
    }

    /// Add a recipe to the shopping list as one recipe group, scaled to `servings`
    /// and linked to `meal_plan_id` if given. Builds the group and its entries directly
    /// because Tandoor's `recipe/{id}/shopping/` endpoint returns 500 since 2.7.6.
    pub async fn add_recipe_to_shopping_list(
        &self,
        recipe: &Recipe,
        servings: f64,
        meal_plan_id: Option<i32>,
        ingredients: &[&StepIngredient],
    ) -> Result<()> {
        anyhow::ensure!(!ingredients.is_empty(), "No ingredients to add");
        // Tandoor caps the group name at 32 characters
        let name: String = recipe.name.chars().take(32).collect();
        let mut group = serde_json::json!({
            "name": name,
            "recipe": recipe.id,
            "servings": servings
        });
        // Tandoor returns 500 for `"mealplan": null`, so only send it when set
        if let Some(id) = meal_plan_id {
            group["mealplan"] = id.into();
        }
        let group = self.api_create("shopping-list-recipe", group).await?;
        let group_id = group["id"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("Tandoor returned no shopping list recipe ID"))?;

        let scale = servings / recipe.servings.unwrap_or(1).max(1) as f64;
        for ing in ingredients {
            let Some(food) = &ing.food else { continue };
            let entry = serde_json::json!({
                "list_recipe": group_id,
                "ingredient": ing.id,
                "food": food.id,
                "unit": ing.unit.as_ref().map(|u| serde_json::json!({"name": u.name})),
                "amount": ing.amount * scale
            });
            if let Err(e) = self.api_create("shopping-list-entry", entry).await {
                // Don't leave a half-filled group behind
                let _ = self.api_delete("shopping-list-recipe", group_id).await;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Add a meal plan's recipe to the shopping list, linked to the plan, skipping
    /// pantry items unless `include_on_hand`.
    pub async fn add_meal_plan_to_shopping(
        &self,
        recipe_id: i32,
        meal_plan_id: i32,
        servings: f64,
        include_on_hand: bool,
    ) -> Result<()> {
        let recipe = self.get_recipe(recipe_id).await?;
        let (ingredients, _) = shopping_ingredients(&recipe, include_on_hand);
        if ingredients.is_empty() {
            return Ok(());
        }
        self.add_recipe_to_shopping_list(&recipe, servings, Some(meal_plan_id), &ingredients)
            .await
    }

    pub async fn update_food_availability(&self, food_id: i32, available: bool) -> Result<Food> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/food/{}/", self.base_url, food_id);
        let request = UpdateFoodRequest {
            food_onhand: Some(available),
        };

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to update food availability").await?;

        let food = response.json().await?;
        Ok(food)
    }

    // Shopping list operations
    pub async fn get_shopping_list(&self) -> Result<PaginatedResponse<ShoppingListEntry>> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/shopping-list-entry/", self.base_url);

        tracing::debug!("Fetching shopping list");

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting shopping list: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Shopping list response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to get shopping list with status {}: {}",
                status,
                error_body
            );
            anyhow::bail!("Failed to get shopping list: {status} - {error_body}");
        }

        // Handle both paginated response and simple array response
        let response_text = response.text().await.map_err(|e| {
            tracing::error!("Failed to read shopping list response: {}", e);
            anyhow::anyhow!("Failed to read response: {e}")
        })?;

        let shopping_list: PaginatedResponse<ShoppingListEntry> =
            if response_text.trim().starts_with('[') {
                // Simple array response (empty list case)
                let entries: Vec<ShoppingListEntry> = serde_json::from_str(&response_text)
                    .map_err(|e| {
                        tracing::error!("Failed to parse shopping list array response: {}", e);
                        anyhow::anyhow!("Invalid array response format: {e}")
                    })?;
                PaginatedResponse {
                    count: entries.len() as i32,
                    next: None,
                    previous: None,
                    results: entries,
                }
            } else {
                // Paginated response
                serde_json::from_str(&response_text).map_err(|e| {
                    tracing::error!("Failed to parse shopping list paginated response: {}", e);
                    anyhow::anyhow!("Invalid paginated response format: {e}")
                })?
            };

        tracing::debug!(
            "Successfully retrieved shopping list with {} items",
            shopping_list.count
        );
        Ok(shopping_list)
    }

    pub async fn add_to_shopping_list(
        &self,
        request: CreateShoppingListEntryRequest,
    ) -> Result<ShoppingListEntry> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/shopping-list-entry/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to add to shopping list").await?;

        let entry = response.json().await?;
        Ok(entry)
    }

    /// Downloads an image for upload to Tandoor. Returns the bytes and a file extension.
    /// Rejects non-images (checked by content type and file signature) and files over
    /// MAX_IMAGE_BYTES.
    pub async fn download_image(&self, url: &str) -> Result<(Vec<u8>, &'static str)> {
        const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
        let parsed = reqwest::Url::parse(url).map_err(|e| anyhow::anyhow!("Invalid URL: {e}"))?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "Only http(s) image URLs are supported"
        );

        let response = self
            .client
            .get(parsed)
            .header("User-Agent", "Mozilla/5.0 (compatible; tandoor-mcp)")
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to download image: {e}"))?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "Image download failed: {status}");
        if let Some(len) = response.content_length() {
            anyhow::ensure!(
                len as usize <= MAX_IMAGE_BYTES,
                "Image is too large ({len} bytes; limit {MAX_IMAGE_BYTES})"
            );
        }
        let bytes = response.bytes().await?.to_vec();
        anyhow::ensure!(
            bytes.len() <= MAX_IMAGE_BYTES,
            "Image is too large ({} bytes; limit {MAX_IMAGE_BYTES})",
            bytes.len()
        );
        let extension = image_extension(&bytes).ok_or_else(|| {
            anyhow::anyhow!("The URL did not return a JPEG, PNG, WebP, or GIF image")
        })?;
        Ok((bytes, extension))
    }

    /// Sets a recipe's photo by uploading the image file. (Tandoor 2.6's own
    /// `image_url` option crashes, so callers download the image first.)
    pub async fn upload_recipe_image(
        &self,
        recipe_id: i32,
        bytes: Vec<u8>,
        extension: &str,
    ) -> Result<serde_json::Value> {
        let mime = match extension {
            "png" => "image/png",
            "webp" => "image/webp",
            "gif" => "image/gif",
            _ => "image/jpeg",
        };
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(format!("recipe.{extension}"))
            .mime_str(mime)?;
        self.send_recipe_image_form(
            recipe_id,
            reqwest::multipart::Form::new().part("image", part),
        )
        .await
    }

    /// Removes a recipe's photo. A form without an `image` field is how Tandoor clears it
    /// (sending an empty `image` crashes Tandoor 2.6).
    pub async fn clear_recipe_image(&self, recipe_id: i32) -> Result<()> {
        self.send_recipe_image_form(
            recipe_id,
            reqwest::multipart::Form::new().text("clear", "1"),
        )
        .await
        .map(|_| ())
    }

    async fn send_recipe_image_form(
        &self,
        recipe_id: i32,
        form: reqwest::multipart::Form,
    ) -> Result<serde_json::Value> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe/{recipe_id}/image/", self.base_url);
        let response = self
            .client
            .put(&url)
            .header("Authorization", auth_header)
            .multipart(form)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to update recipe image: {status} - {error_body}");
        }
        Ok(response.json().await.unwrap_or(serde_json::Value::Null))
    }

    // Generic JSON helpers for simple resources (shopping lists, supermarkets,
    // categories, ...). `resource` is the API path segment, e.g. "supermarket".

    /// Every object of a resource, following pagination.
    pub async fn api_list_all(&self, resource: &str) -> Result<Vec<serde_json::Value>> {
        self.api_list_all_query(resource, &[]).await
    }

    /// Every object of a resource matching the query parameters, following pagination.
    pub async fn api_list_all_query(
        &self,
        resource: &str,
        query: &[(&str, String)],
    ) -> Result<Vec<serde_json::Value>> {
        let auth_header = self.get_auth_header()?;
        let mut first = reqwest::Url::parse(&format!("{}/api/{resource}/", self.base_url))?;
        first
            .query_pairs_mut()
            .append_pair("page_size", "100")
            .extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        let mut url = Some(first.to_string());
        let mut items = Vec::new();

        while let Some(page_url) = url {
            let response = self
                .client
                .get(&page_url)
                .header("Authorization", &auth_header)
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;
            let status = response.status();
            if !status.is_success() {
                let error_body = response.text().await.unwrap_or_default();
                anyhow::bail!("Failed to list {resource}: {status} - {error_body}");
            }
            let body: serde_json::Value = response.json().await?;
            match body {
                serde_json::Value::Array(page) => {
                    items.extend(page);
                    url = None;
                }
                mut page => {
                    if let Some(serde_json::Value::Array(results)) = page.get_mut("results") {
                        items.append(results);
                    }
                    url = page
                        .get("next")
                        .and_then(|n| n.as_str())
                        .map(str::to_string);
                }
            }
        }
        Ok(items)
    }

    pub async fn api_get(&self, resource: &str, id: i64) -> Result<serde_json::Value> {
        self.api_send(reqwest::Method::GET, resource, Some(id), None)
            .await
    }

    pub async fn api_create(
        &self,
        resource: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.api_send(reqwest::Method::POST, resource, None, Some(body))
            .await
    }

    pub async fn api_update(
        &self,
        resource: &str,
        id: i64,
        body: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.api_send(reqwest::Method::PATCH, resource, Some(id), Some(body))
            .await
    }

    pub async fn api_delete(&self, resource: &str, id: i64) -> Result<()> {
        self.api_send(reqwest::Method::DELETE, resource, Some(id), None)
            .await
            .map(|_| ())
    }

    async fn api_send(
        &self,
        method: reqwest::Method,
        resource: &str,
        id: Option<i64>,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let auth_header = self.get_auth_header()?;
        let url = match id {
            Some(id) => format!("{}/api/{resource}/{id}/", self.base_url),
            None => format!("{}/api/{resource}/", self.base_url),
        };
        let mut request = self
            .client
            .request(method.clone(), &url)
            .header("Authorization", auth_header);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("{method} {resource} failed: {status} - {error_body}");
        }
        let text = response.text().await.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// Tandoor's version from the public server-settings endpoint, e.g. "2.7.9".
    /// None when this Tandoor doesn't report one.
    pub async fn server_version(&self) -> Result<Option<String>> {
        let url = format!("{}/api/server-settings/current/", self.base_url);
        let mut request = self.client.get(&url);
        if let Ok(auth_header) = self.get_auth_header() {
            request = request.header("Authorization", auth_header);
        }
        let response = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;
        // Older versions redirect unknown API paths to the login page
        if !response.status().is_success()
            || !response.url().path().starts_with("/api/server-settings")
        {
            return Ok(None);
        }
        let body: serde_json::Value = match response.json().await {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        Ok(body["version"]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from))
    }

    // Inventory (the Pantry page). Older Tandoor versions don't have these endpoints
    // and only track the per-food `food_onhand` flag.

    /// Whether this Tandoor instance has the Inventory API. Versions before it answer
    /// unknown API paths with a 404, or (2.5 and older) redirect them to the login page.
    pub async fn inventory_supported(&self) -> Result<bool> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/inventory-location/?page_size=1", self.base_url);
        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;
        let status = response.status();
        let redirected = !response.url().path().starts_with("/api/inventory-location");
        if status == reqwest::StatusCode::NOT_FOUND || redirected {
            return Ok(false);
        }
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to check inventory support: {status} - {error_body}");
        }
        Ok(true)
    }

    pub async fn list_inventory_locations(&self) -> Result<Vec<InventoryLocation>> {
        self.api_list_all("inventory-location")
            .await?
            .into_iter()
            .map(|v| Ok(serde_json::from_value(v)?))
            .collect()
    }

    pub async fn list_inventory_entries(&self) -> Result<Vec<InventoryEntry>> {
        self.api_list_all("inventory-entry")
            .await?
            .into_iter()
            .map(|v| Ok(serde_json::from_value(v)?))
            .collect()
    }

    /// Every unit in the space, following pagination.
    pub async fn list_all_units(&self) -> Result<Vec<Unit>> {
        Ok(self
            .api_list_all("unit")
            .await?
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect())
    }

    /// Every shopping list entry, following pagination.
    pub async fn get_all_shopping_entries(&self) -> Result<Vec<ShoppingListEntry>> {
        let auth_header = self.get_auth_header()?;
        let mut url = Some(format!(
            "{}/api/shopping-list-entry/?page_size=100",
            self.base_url
        ));
        let mut entries = Vec::new();

        while let Some(page_url) = url {
            let response = self
                .client
                .get(&page_url)
                .header("Authorization", &auth_header)
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

            let status = response.status();
            if !status.is_success() {
                let error_body = response.text().await.unwrap_or_default();
                anyhow::bail!("Failed to get shopping list: {status} - {error_body}");
            }
            let page: PaginatedResponse<ShoppingListEntry> = response
                .json()
                .await
                .map_err(|e| anyhow::anyhow!("Invalid shopping list response: {e}"))?;
            entries.extend(page.results);
            url = page.next;
        }
        Ok(entries)
    }

    /// Add one entry. The unit is given by name; Tandoor reuses or creates it.
    pub async fn add_shopping_entry(
        &self,
        food_id: i32,
        unit: Option<&str>,
        amount: f64,
        shopping_lists: &[NamedRef],
    ) -> Result<ShoppingListEntry> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/shopping-list-entry/", self.base_url);
        let body = serde_json::json!({
            "food": food_id,
            "unit": unit.map(|name| serde_json::json!({"name": name})),
            "amount": amount,
            "shopping_lists": shopping_lists
        });

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to add to shopping list: {status} - {error_body}");
        }
        let entry = response.json().await?;
        Ok(entry)
    }

    /// Adds several entries one at a time. (Tandoor's `shopping-list-entry/bulk/`
    /// endpoint only bulk-updates existing entries; it can't create them.)
    pub async fn add_bulk_to_shopping_list(
        &self,
        entries: Vec<CreateShoppingListEntryRequest>,
    ) -> Result<Vec<ShoppingListEntry>> {
        let mut added = Vec::with_capacity(entries.len());
        for entry in entries {
            added.push(self.add_to_shopping_list(entry).await?);
        }
        Ok(added)
    }

    pub async fn update_shopping_list_entry(
        &self,
        entry_id: i32,
        request: UpdateShoppingListEntryRequest,
    ) -> Result<ShoppingListEntry> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/shopping-list-entry/{}/", self.base_url, entry_id);

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to update shopping list entry").await?;

        let entry = response.json().await?;
        Ok(entry)
    }

    pub async fn delete_shopping_list_entry(&self, entry_id: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/shopping-list-entry/{}/", self.base_url, entry_id);

        let response = self
            .client
            .delete(&url)
            .header("Authorization", auth_header)
            .send()
            .await?;

        error_for_status(response, "Failed to delete shopping list entry").await?;

        Ok(())
    }

    // Meal planning operations
    pub async fn get_meal_plans(
        &self,
        from_date: Option<&str>,
        to_date: Option<&str>,
    ) -> Result<PaginatedResponse<MealPlan>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/meal-plan/", self.base_url);

        let mut params = vec![];
        if let Some(from) = from_date {
            params.push(format!("from_date={from}"));
        }
        if let Some(to) = to_date {
            params.push(format!("to_date={to}"));
        }

        if !params.is_empty() {
            url.push('?');
            url.push_str(&params.join("&"));
        }

        tracing::debug!("Getting meal plans from {:?} to {:?}", from_date, to_date);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting meal plans: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Meal plans response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to get meal plans with status {}: {}",
                status,
                error_body
            );
            anyhow::bail!("Failed to get meal plans: {status} - {error_body}");
        }

        let meal_plans: PaginatedResponse<MealPlan> = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse meal plans response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::debug!("Successfully retrieved {} meal plans", meal_plans.count);
        Ok(meal_plans)
    }

    pub async fn create_meal_plan(&self, request: CreateMealPlanRequest) -> Result<MealPlan> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/meal-plan/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to create meal plan").await?;

        let meal_plan = response.json().await?;
        Ok(meal_plan)
    }

    /// The user's "add meal plans to the shopping list automatically" setting.
    pub async fn mealplan_autoadd_shopping(&self) -> Result<bool> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/user-preference/", self.base_url);
        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await?;
        let response = error_for_status(response, "Failed to get user preferences").await?;
        let prefs: serde_json::Value = response.json().await?;
        // A list with the requesting user's preferences (older versions: one object)
        let prefs = prefs.get(0).unwrap_or(&prefs);
        Ok(prefs["mealplan_autoadd_shopping"]
            .as_bool()
            .unwrap_or(false))
    }

    pub async fn get_meal_plan(&self, plan_id: i32) -> Result<MealPlan> {
        let auth_header = self.get_auth_header()?;
        let url = format!(
            "{}/api/meal-plan/{}/?{MEAL_PLAN_ANY_DATE}",
            self.base_url, plan_id
        );

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to get meal plan").await?;
        Ok(response.json().await?)
    }

    pub async fn update_meal_plan(
        &self,
        plan_id: i32,
        body: serde_json::Value,
    ) -> Result<MealPlan> {
        let auth_header = self.get_auth_header()?;
        let url = format!(
            "{}/api/meal-plan/{}/?{MEAL_PLAN_ANY_DATE}",
            self.base_url, plan_id
        );

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to update meal plan {plan_id}: {status} - {error_body}");
        }

        let meal_plan = response.json().await?;
        Ok(meal_plan)
    }

    pub async fn delete_meal_plan(&self, plan_id: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!(
            "{}/api/meal-plan/{}/?{MEAL_PLAN_ANY_DATE}",
            self.base_url, plan_id
        );

        let response = self
            .client
            .delete(&url)
            .header("Authorization", auth_header)
            .send()
            .await?;

        error_for_status(response, "Failed to delete meal plan").await?;

        Ok(())
    }

    // Meal types
    pub async fn get_meal_types(&self) -> Result<PaginatedResponse<MealType>> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/meal-type/", self.base_url);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to get meal types").await?;

        let meal_types = response.json().await?;
        Ok(meal_types)
    }

    // Cook log operations
    pub async fn get_cook_log(
        &self,
        recipe_id: Option<i32>,
        days_back: Option<i32>,
    ) -> Result<PaginatedResponse<CookLog>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/cook-log/", self.base_url);

        let mut params = vec![];
        if let Some(recipe) = recipe_id {
            params.push(format!("recipe={recipe}"));
        }
        if let Some(days) = days_back {
            // Calculate from_date based on days_back
            let from_date = chrono::Utc::now() - chrono::Duration::days(days as i64);
            params.push(format!("from_date={}", from_date.format("%Y-%m-%d")));
        }

        if !params.is_empty() {
            url.push('?');
            url.push_str(&params.join("&"));
        }

        tracing::debug!(
            "Getting cook log for recipe_id: {:?}, days_back: {:?}",
            recipe_id,
            days_back
        );

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting cook log: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::trace!("Cook log response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to get cook log with status {}: {}",
                status,
                error_body
            );
            anyhow::bail!("Failed to get cook log: {status} - {error_body}");
        }

        let cook_log: PaginatedResponse<CookLog> = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse cook log response: {}", e);
            anyhow::anyhow!("Invalid response format: {e}")
        })?;

        tracing::debug!("Successfully retrieved {} cook log entries", cook_log.count);
        Ok(cook_log)
    }

    pub async fn log_cooked_recipe(&self, request: CreateCookLogRequest) -> Result<CookLog> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/cook-log/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await?;

        let response = error_for_status(response, "Failed to log cooked recipe").await?;

        let cook_log = response.json().await?;
        Ok(cook_log)
    }

    // Utility operations
    /// Search keywords by name (Tandoor's fuzzy `query` filter; callers match exactly).
    pub async fn search_keywords(&self, query: &str) -> Result<PaginatedResponse<Keyword>> {
        let auth_header = self.get_auth_header()?;
        let url = format!(
            "{}/api/keyword/?query={}&page_size=25",
            self.base_url,
            urlencoding::encode(query)
        );

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to search keywords: {status} - {error_body}");
        }
        let keywords = response.json().await?;
        Ok(keywords)
    }

    pub async fn get_keywords(&self) -> Result<PaginatedResponse<Keyword>> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/keyword/", self.base_url);

        tracing::debug!("Making request to get keywords: {}", url);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting keywords: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::debug!("Keywords response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!(
                "Failed to get keywords with status {}: {}",
                status,
                error_body
            );

            match status.as_u16() {
                401 => anyhow::bail!("Authentication expired or invalid. Please re-authenticate."),
                403 => anyhow::bail!("Access denied to keywords endpoint. Check user permissions."),
                404 => anyhow::bail!(
                    "Keywords endpoint not found. Check Tandoor version and API availability."
                ),
                500..=599 => {
                    anyhow::bail!("Tandoor server error getting keywords ({status}): {error_body}")
                }
                _ => anyhow::bail!("Failed to get keywords with status {status}: {error_body}"),
            }
        }

        let keywords: PaginatedResponse<Keyword> = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse keywords response: {}", e);
            anyhow::anyhow!("Invalid response format from Tandoor server: {e}")
        })?;

        tracing::debug!("Successfully retrieved {} keywords", keywords.count);
        Ok(keywords)
    }

    pub async fn get_units(&self) -> Result<PaginatedResponse<Unit>> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/unit/", self.base_url);

        tracing::debug!("Making request to get units: {}", url);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| {
                tracing::error!("Network error getting units: {}", e);
                anyhow::anyhow!("Failed to connect to Tandoor API: {e}")
            })?;

        let status = response.status();
        tracing::debug!("Units response status: {}", status);

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unable to read error response".to_string());
            tracing::error!("Failed to get units with status {}: {}", status, error_body);

            match status.as_u16() {
                401 => anyhow::bail!("Authentication expired or invalid. Please re-authenticate."),
                403 => anyhow::bail!("Access denied to units endpoint. Check user permissions."),
                404 => anyhow::bail!(
                    "Units endpoint not found. Check Tandoor version and API availability."
                ),
                500..=599 => {
                    anyhow::bail!("Tandoor server error getting units ({status}): {error_body}")
                }
                _ => anyhow::bail!("Failed to get units with status {status}: {error_body}"),
            }
        }

        let units: PaginatedResponse<Unit> = response.json().await.map_err(|e| {
            tracing::error!("Failed to parse units response: {}", e);
            anyhow::anyhow!("Invalid response format from Tandoor server: {e}")
        })?;

        tracing::debug!("Successfully retrieved {} units", units.count);
        Ok(units)
    }

    pub async fn import_recipe_from_url(&self, url: &str) -> Result<RecipeFromSourceResponse> {
        let auth_header = self.get_auth_header()?;
        let api_url = format!("{}/api/recipe-from-source/", self.base_url);

        let body = serde_json::json!({ "url": url });
        let response = self
            .client
            .post(&api_url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let result: RecipeFromSourceResponse = response
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Invalid response from recipe import endpoint: {e}"))?;
        Ok(result)
    }

    /// Patch a single recipe step. Only the fields in `body` change; passing `ingredients`
    /// replaces this step's ingredients without touching other steps.
    pub async fn update_step(&self, id: i32, body: serde_json::Value) -> Result<Step> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/step/{}/", self.base_url, id);

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to update step {id}: {status} - {error_body}");
        }

        let step = response.json().await?;
        Ok(step)
    }

    pub async fn update_recipe(&self, id: i32, body: serde_json::Value) -> Result<Recipe> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe/{}/", self.base_url, id);

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to update recipe {id}: {status} - {error_body}");
        }

        let recipe = response.json().await?;
        Ok(recipe)
    }

    pub async fn delete_recipe(&self, id: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe/{}/", self.base_url, id);

        let response = self
            .client
            .delete(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        error_for_status(response, &format!("Failed to delete recipe {id}")).await?;
        Ok(())
    }

    pub async fn get_recipe_books(
        &self,
        query: Option<&str>,
    ) -> Result<PaginatedResponse<RecipeBook>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/recipe-book/", self.base_url);
        if let Some(q) = query {
            url.push_str(&format!("?query={}", urlencoding::encode(q)));
        }

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let response = error_for_status(response, "Failed to get recipe books").await?;
        let books = response.json().await?;
        Ok(books)
    }

    pub async fn create_recipe_book(&self, request: CreateRecipeBookRequest) -> Result<RecipeBook> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe-book/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to create recipe book: {status} - {error_body}");
        }
        let book = response.json().await?;
        Ok(book)
    }

    pub async fn update_recipe_book(&self, id: i32, body: serde_json::Value) -> Result<RecipeBook> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe-book/{}/", self.base_url, id);

        let response = self
            .client
            .patch(&url)
            .header("Authorization", auth_header)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to update recipe book {id}: {status} - {error_body}");
        }
        let book = response.json().await?;
        Ok(book)
    }

    pub async fn delete_recipe_book(&self, id: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe-book/{}/", self.base_url, id);

        let response = self
            .client
            .delete(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        error_for_status(response, &format!("Failed to delete recipe book {id}")).await?;
        Ok(())
    }

    pub async fn get_recipe_book_entries(
        &self,
        book_id: Option<i32>,
    ) -> Result<PaginatedResponse<RecipeBookEntry>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/recipe-book-entry/", self.base_url);
        if let Some(b) = book_id {
            url.push_str(&format!("?book={b}"));
        }

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let response = error_for_status(response, "Failed to get recipe book entries").await?;
        let entries = response.json().await?;
        Ok(entries)
    }

    pub async fn add_to_recipe_book(
        &self,
        request: CreateRecipeBookEntryRequest,
    ) -> Result<RecipeBookEntry> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe-book-entry/", self.base_url);

        let response = self
            .client
            .post(&url)
            .header("Authorization", auth_header)
            .json(&request)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let status = response.status();
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            anyhow::bail!("Failed to add recipe to book: {status} - {error_body}");
        }
        let entry = response.json().await?;
        Ok(entry)
    }

    pub async fn remove_from_recipe_book(&self, entry_id: i32) -> Result<()> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/recipe-book-entry/{}/", self.base_url, entry_id);

        let response = self
            .client
            .delete(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        error_for_status(
            response,
            &format!("Failed to remove recipe book entry {entry_id}"),
        )
        .await?;
        Ok(())
    }

    pub async fn get_supermarkets(&self) -> Result<PaginatedResponse<Supermarket>> {
        let auth_header = self.get_auth_header()?;
        let url = format!("{}/api/supermarket/", self.base_url);

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let response = error_for_status(response, "Failed to get supermarkets").await?;
        let supermarkets = response.json().await?;
        Ok(supermarkets)
    }

    pub async fn get_unit_conversions(
        &self,
        food_id: Option<i64>,
    ) -> Result<PaginatedResponse<UnitConversion>> {
        let auth_header = self.get_auth_header()?;
        let mut url = format!("{}/api/unit-conversion/", self.base_url);
        if let Some(f) = food_id {
            url.push_str(&format!("?food={f}"));
        }

        let response = self
            .client
            .get(&url)
            .header("Authorization", auth_header)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to connect to Tandoor API: {e}"))?;

        let response = error_for_status(response, "Failed to get unit conversions").await?;
        let conversions = response.json().await?;
        Ok(conversions)
    }
}

/// File extension for an image, identified by its signature bytes.
pub fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

/// The ingredients of `recipe` that belong on a shopping list, in recipe order, and
/// the names of foods skipped as on hand (unless `include_on_hand`).
pub fn shopping_ingredients(
    recipe: &Recipe,
    include_on_hand: bool,
) -> (Vec<&StepIngredient>, Vec<String>) {
    let mut steps: Vec<_> = recipe.steps.iter().collect();
    steps.sort_by_key(|s| (s.order, s.id));
    let mut ingredients = Vec::new();
    let mut skipped_on_hand: Vec<String> = Vec::new();
    for ing in steps.into_iter().flat_map(|s| &s.ingredients) {
        let Some(food) = &ing.food else { continue };
        if ing.is_header || food.ignore_shopping {
            continue;
        }
        if food.food_onhand && !include_on_hand {
            if !skipped_on_hand.contains(&food.name) {
                skipped_on_hand.push(food.name.clone());
            }
            continue;
        }
        ingredients.push(ing);
    }
    (ingredients, skipped_on_hand)
}
