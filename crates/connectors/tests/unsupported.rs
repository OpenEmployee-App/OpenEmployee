use openemployee_connectors::{Client, Error, manifests};

/// Missing methods must refuse the operation, not fall back to a scan,
/// public route, or another adapter. No server is listening on this base.
#[tokio::test]
async fn undeclared_operations_refuse_without_a_provider() {
    for manifest in manifests() {
        let provider = manifest.provider;
        if matches!(provider, "web" | "google.sites" | "imap" | "smb") {
            // Checked on the bound clients in their TLS / handle fixtures.
            continue;
        }
        let endpoint = match provider {
            "onedrive" => "http://127.0.0.1:0/me/drive",
            "sharepoint" => "http://127.0.0.1:0/sites/demo/drive",
            _ => "http://127.0.0.1:0/",
        };
        let credential = match provider {
            "s3" | "r2" | "oci.storage" => {
                r#"{"region":"auto","access_key_id":"fixture","secret_access_key":"sample"}"#
            }
            "bookstack" | "discourse" | "gong" | "guru" | "highspot" | "testrail" | "zulip" => {
                "fixture:sample"
            }
            _ => "fixture",
        };
        let client = Client::new(provider, endpoint, credential).unwrap();
        let declared = manifest.operations;
        if !declared.contains(&"discover") {
            assert_eq!(
                client.discover(None).await,
                Err(Error::Unsupported),
                "{provider}"
            );
        }
        if !declared.contains(&"scan") {
            assert_eq!(
                client.scan("scope", None).await,
                Err(Error::Unsupported),
                "{provider}"
            );
        }
        if !declared.contains(&"read") {
            assert_eq!(
                client.read("scope", "id").await,
                Err(Error::Unsupported),
                "{provider}"
            );
        }
        if !declared.contains(&"search") {
            assert_eq!(
                client.search("scope", "query", None).await,
                Err(Error::Unsupported),
                "{provider}"
            );
        }
    }
}
