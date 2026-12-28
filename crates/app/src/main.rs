#[tokio::main]
async fn main() -> anyhow::Result<()> {
    openemployee::run().await
}
