use super::{Backend, Client, Error, Result, check_id};

impl Client {
    /// Confirm a change in selection using the mailbox or share binding,
    /// without fetching the message body or reading a file.
    pub async fn verify_native_departure(&self, collection: &str, id: &str) -> Result<()> {
        check_id(collection)?;
        check_id(id)?;
        match &self.0 {
            Backend::Imap(mailbox) => mailbox.departure(collection, id).await,
            #[cfg(target_os = "linux")]
            Backend::Smb(share) => share.departure(collection, id).await,
            _ => Err(Error::Unsupported),
        }
    }
}

/// Validate endpoint syntax only. Authorization, the operator share binding,
/// and TLS identity are separate checks made when opening the source.
pub fn validate_native_endpoint(provider: &str, endpoint: &str) -> Result<()> {
    let authority = match provider {
        "smb" => endpoint.strip_prefix("smb://"),
        "imap" => endpoint.strip_prefix("imaps://"),
        _ => return Err(Error::Unsupported),
    }
    .ok_or(Error::InvalidInput)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.is_empty()
        || authority.len() > 260
        || authority.contains(['/', '\\', '@', '?', '#', '%'])
        || authority.bytes().any(|b| !b.is_ascii_graphic())
    {
        return Err(Error::InvalidInput);
    }
    if provider == "smb" {
        if authority.len() > 63
            || !authority.starts_with(|c: char| c.is_ascii_lowercase())
            || !authority
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(Error::InvalidInput);
        }
    } else {
        let host = authority.strip_suffix(":993").unwrap_or(authority);
        if host.len() > 253
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(Error::InvalidInput);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_endpoints_cannot_supply_credentials_paths_ports_or_query_arguments() {
        let alias = url::Url::parse("smb://finance").unwrap();
        assert_eq!(alias.as_str(), "smb://finance");
        for valid in ["smb://finance", "smb://finance-1/"] {
            assert_eq!(validate_native_endpoint("smb", valid), Ok(()));
        }
        for invalid in [
            "smb://SERVER",
            "smb://user@host",
            "smb://host/share",
            "smb://host:445",
            "smb://..",
            "smb://host%2Fshare",
            "smb://alias/../",
            "smb://host?share=x",
            "file:///etc",
        ] {
            assert_eq!(
                validate_native_endpoint("smb", invalid),
                Err(Error::InvalidInput)
            );
        }
        for valid in ["imaps://mail.example.org", "imaps://mail.example.org:993/"] {
            assert_eq!(validate_native_endpoint("imap", valid), Ok(()));
        }
        for invalid in [
            "imap://host",
            "imaps://user:password@host",
            "imaps://host:143",
            "imaps://host/INBOX",
            "imaps://host#x",
            "imaps://host:993:993",
            "imaps://host\n",
        ] {
            assert_eq!(
                validate_native_endpoint("imap", invalid),
                Err(Error::InvalidInput)
            );
        }
        assert_eq!(
            validate_native_endpoint("web", "smb://finance"),
            Err(Error::Unsupported)
        );
    }
}
