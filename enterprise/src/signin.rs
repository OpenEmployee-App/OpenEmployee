use axum::{
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Response},
};

// A rejected browser navigation needs a way back without repeating the IdP
// request. Keep the status code and never include callback data in the page.
pub(crate) async fn recover(request: HeaderMap, response: Response) -> Response {
    let status = response.status();
    if !(status.is_client_error() || status.is_server_error())
        || !request
            .get("sec-fetch-dest")
            .is_some_and(|value| value == "document")
    {
        return response;
    }
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self'; base-uri 'none'; frame-ancestors 'none'"),
        ],
        Html(include_str!("../assets/signin-retry.html")),
    )
        .into_response()
}
