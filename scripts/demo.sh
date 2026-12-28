#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
if [ -z "${DATABASE_URL:-}" ]; then
    unset OPENEMPLOYEE_DEV_DB_PASSWORD OPENEMPLOYEE_DEV_DB_PORT
    docker compose -p openemployee-dev up -d --wait db
    export DATABASE_URL=postgres://openemployee:openemployee_fixture@127.0.0.1:15432/openemployee
fi
exec cargo run --locked --quiet -p openemployee -- demo "$@"
