//! Optional fixed, credential-free public HTTPS smoke check.
use openemployee_connectors::Client;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::new("web", "https://example.com/", "")?;
    let page = client.scan("page", None).await?;
    let doc = page.items.first().ok_or("no page")?;
    assert_eq!(doc.title, "Example Domain");
    assert_eq!(client.read("page", "content").await?.revision, doc.revision);
    println!("Public HTML page retrieved and revision rechecked");
    Ok(())
}
