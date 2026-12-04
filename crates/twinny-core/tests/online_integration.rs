//! Explicitly invoked live tests. They are ignored during normal CI and must only
//! run in the trusted manual workflow with repository secrets injected.
use serde_json::json;

#[tokio::test]
#[ignore = "requires a trusted manual run and a DeepSeek official API key"]
async fn deepseek_responses_api_real_request() {
    let api_key = std::env::var("OPENAI_API_KEY").expect("authorized test secret is configured");
    let response = reqwest::Client::new()
        .post("https://api.deepseek.com/responses")
        .bearer_auth(api_key)
        .json(&json!({
            "model": "deepseek-flash",
            "input": "Reply with the single word OK.",
            "max_output_tokens": 8
        }))
        .send()
        .await
        .expect("DeepSeek Responses endpoint must be reachable");
    assert!(
        response.status().is_success(),
        "DeepSeek Responses request failed with HTTP status {}",
        response.status().as_u16()
    );
    let body: serde_json::Value = response
        .json()
        .await
        .expect("DeepSeek response must be JSON");
    assert_eq!(
        body.get("object").and_then(|value| value.as_str()),
        Some("response")
    );
    assert!(
        body.get("output")
            .and_then(|value| value.as_array())
            .is_some()
    );
}

#[tokio::test]
#[ignore = "requires trusted Feishu application secrets"]
async fn feishu_application_token_real_request() {
    let app_id =
        std::env::var("TWINNY_LARK_APP_ID").expect("authorized Feishu app id is configured");
    let app_secret = std::env::var("TWINNY_LARK_APP_SECRET")
        .expect("authorized Feishu app secret is configured");
    let response = reqwest::Client::new()
        .post("https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal")
        .json(&json!({ "app_id": app_id, "app_secret": app_secret }))
        .send()
        .await
        .expect("Feishu token endpoint must be reachable");
    assert!(
        response.status().is_success(),
        "Feishu token request failed with HTTP status {}",
        response.status().as_u16()
    );
    let body: serde_json::Value = response
        .json()
        .await
        .expect("Feishu token response must be JSON");
    assert_eq!(
        body.get("code").and_then(|value| value.as_i64()),
        Some(0),
        "Feishu rejected the configured application credentials"
    );
    assert!(
        body.get("tenant_access_token")
            .and_then(|value| value.as_str())
            .is_some_and(|token| !token.is_empty())
    );
}
