# Optional private search service

You can use an existing JSON-capable SearXNG service instead. This Compose
project runs the upstream service separately from OpenEmployee. SearXNG is
AGPL-3.0-or-later. Obtain the image and corresponding source from its
[publisher](https://github.com/searxng/searxng).

## Choose where searches go

Review [settings.yml](settings.yml) before starting. A private service
still sends queries to the engines it loads. The example keeps only
`duckduckgo`, disables autocomplete and favicon resolution, and loads
no optional plugins. That also disables upstream tracker URL cleanup
and its external rule downloads. Treat every returned URL as untrusted.

To choose other engines, make a private copy of the settings, change
`use_default_settings.engines.keep_only` and set
`OPENEMPLOYEE_SEARXNG_SETTINGS` to the absolute path of that copy.
The file must be readable by the service. Do not add engines on top of
unfiltered defaults. For a custom engine, use `keep_only: []` and an
explicit top-level `engines` list. Include at least one enabled engine
in the general category. Restrict outbound traffic at the network
boundary as well: an engine may have multiple destinations, perform
redirects or use background services.

## Start on the executor host

Choose an approved image, preferably pinned by digest. From this directory
set `OPENEMPLOYEE_SEARXNG_IMAGE` to that complete image reference.
Create a private environment file outside the checkout once, in a directory
you control. The following example fails if the file already exists:

```sh
export OE_SEARCH_ENV=/etc/openemployee/search.env
python3 - <<'PY'
import os, secrets
fd = os.open(os.environ["OE_SEARCH_ENV"], os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
with os.fdopen(fd, "w") as handle:
    print("OPENEMPLOYEE_SEARXNG_SECRET=" + secrets.token_hex(32), file=handle)
PY
docker compose --env-file "$OE_SEARCH_ENV" config --quiet
docker compose --env-file "$OE_SEARCH_ENV" up -d --wait
```

The mounted settings file prevents automatic secret generation. Keep the
same private secret across restarts. It is for SearXNG only; do not add it
as a search credential in OpenEmployee. Protect Docker administration and
avoid logging rendered Compose configuration or container environments.

The default published address is `http://127.0.0.1:8088`. Set
`OPENEMPLOYEE_SEARCH_PORT` before startup to use a different loopback port.
The health check reads `/config` without submitting a query. It checks for
an enabled general engine, not that the engine will accept a search.
Compare the loaded names and enabled flags to the approved list:

```sh
curl --fail --silent --show-error http://127.0.0.1:8088/config |
  python3 -c 'import json,sys; print([(e["name"], e["enabled"]) for e in json.load(sys.stdin)["engines"]])'
```

Register the base URL without `/search` under
[Web search](../connectors.md#optional-web-search). Loopback works only
from the same host namespace. A containerized or remote executor needs
its own approved, access-controlled HTTPS path to the service. Keep
the backend private. Check actual engine behavior with approved test
terms before allowing business queries. Recreate the service and check
the engine list again after changing the settings or image.

Stop this project with `docker compose --env-file "$OE_SEARCH_ENV" down`.
Revoke the OpenEmployee connection separately when retiring it.

## Interpret an incomplete reply

SearXNG can return HTTP 200 when its selected engine failed or is suspended.
An incomplete reply does not establish that there were no matches. A
provider can also normalize the approved query, for example collapsing
repeated spaces. When its echo differs, inspect the wording and arrange
a new approval. OpenEmployee does not silently accept a changed query.
Test a permitted query against the chosen image and engine before
enabling a worker. A healthy service alone does not establish search access.
