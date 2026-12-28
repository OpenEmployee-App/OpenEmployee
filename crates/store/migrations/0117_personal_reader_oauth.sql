-- A personal connection is separate from the indexer and worker identities.
CREATE TABLE knowledge_oauth_apps (
    connection_id uuid PRIMARY KEY REFERENCES knowledge_sources(connection_id),
    registration uuid NOT NULL UNIQUE,
    company_id uuid NOT NULL REFERENCES company(id),
    provider text NOT NULL CHECK(provider IN ('google.drive','google.gmail','microsoft.graph','linear')),
    endpoint text NOT NULL,
    tenant text NOT NULL,
    client_id text NOT NULL,
    client_secret bytea NOT NULL,
    redirect_uri text NOT NULL,
    scopes text[] NOT NULL,
    registered_by uuid NOT NULL REFERENCES principals(id),
    registered_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE knowledge_oauth_flows (
    id uuid PRIMARY KEY,
    registration uuid NOT NULL REFERENCES knowledge_oauth_apps(registration) ON DELETE CASCADE,
    employee uuid NOT NULL REFERENCES principals(id),
    session_id uuid NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    state_hash text NOT NULL UNIQUE,
    browser_hash text NOT NULL,
    authority text NOT NULL,
    deadline timestamptz NOT NULL,
    verifier bytea,
    taken_at timestamptz,
    subject text,
    account_label text,
    staged_access bytea,
    staged_refresh bytea,
    token_expiry timestamptz,
    UNIQUE(registration,employee),
    CHECK ((taken_at IS NULL)=(verifier IS NOT NULL)),
    CHECK (num_nonnulls(subject,staged_access,staged_refresh,token_expiry) IN (0,4)),
    CHECK (subject IS NULL OR taken_at IS NOT NULL)
);
CREATE INDEX knowledge_oauth_flow_expiry ON knowledge_oauth_flows(deadline);
CREATE INDEX knowledge_oauth_session ON knowledge_oauth_flows(session_id);

CREATE TABLE knowledge_oauth_grants (
    identity_id uuid PRIMARY KEY REFERENCES knowledge_identities(id),
    registration uuid NOT NULL REFERENCES knowledge_oauth_apps(registration) ON DELETE CASCADE,
    generation bigint NOT NULL DEFAULT 1 CHECK (generation>0),
    consent_until timestamptz NOT NULL,
    account_label text,
    refresh_secret bytea,
    lease uuid,
    lease_until timestamptz,
    reconnect boolean NOT NULL DEFAULT false,
    CHECK ((lease IS NULL)=(lease_until IS NULL)),
    CHECK (refresh_secret IS NOT NULL OR lease IS NULL)
);
CREATE INDEX knowledge_oauth_grant_app ON knowledge_oauth_grants(registration);

-- A revoked session cannot complete an earlier consent. A local
-- disconnection also destroys the means of renewing it.
CREATE FUNCTION clear_reader_oauth_session() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_oauth_flows WHERE session_id=NEW.session_id;
    RETURN NEW;
END
$$;
CREATE TRIGGER clear_reader_oauth_session AFTER UPDATE OF revoked_at ON sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION clear_reader_oauth_session();

CREATE FUNCTION clear_reader_oauth_grant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE knowledge_oauth_grants SET refresh_secret=NULL,account_label=NULL,lease=NULL,lease_until=NULL,
        generation=generation+1 WHERE identity_id=NEW.id;
    DELETE FROM knowledge_oauth_flows f USING knowledge_oauth_apps a
        WHERE a.registration=f.registration AND a.connection_id=NEW.connection_id
        AND f.employee=NEW.principal_id;
    RETURN NEW;
END
$$;
CREATE TRIGGER clear_reader_oauth_grant AFTER UPDATE OF revoked_at ON knowledge_identities
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION clear_reader_oauth_grant();

CREATE FUNCTION close_reader_oauth_app() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_oauth_apps WHERE connection_id=NEW.id;
    RETURN NEW;
END
$$;
CREATE TRIGGER close_reader_oauth_app AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION close_reader_oauth_app();
