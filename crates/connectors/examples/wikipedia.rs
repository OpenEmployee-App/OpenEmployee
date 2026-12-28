//! Optional anonymous read-only smoke test; never runs in the fixture suite.
use openemployee_connectors::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let c = Client::new("wikipedia", "https://en.wikipedia.org/w", "")?;
    let namespaces = c.discover(None).await?;
    assert!(namespaces.items.iter().any(|r| r.id == "0"));
    let hits = c.search("0", "Rust programming language", None).await?;
    let first = hits.items.first().ok_or("no visible Wikipedia result")?;
    let live = c.read("0", &first.id).await?;
    assert_eq!(live.revision, first.revision);
    println!(
        "{} namespaces; {} hits; first visible revision rechecked",
        namespaces.items.len(),
        hits.items.len()
    );
    Ok(())
}
