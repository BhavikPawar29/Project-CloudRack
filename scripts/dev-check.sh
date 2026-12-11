
#!/usr/bin/env bash

set -Eeuo pipefail

# Resolve the CloudRack project directory
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
COMPOSE_FILE="$ROOT_DIR/infra/compose.yaml"

# Simple status messages
pass() {
    echo "[PASS] $1"
}

fail() {
    echo "[FAIL] $1"
    exit 1
}

echo "================================"
echo "       CloudRack Preflight"
echo "================================"

# Check Docker availability
if ! docker info >/dev/null 2>&1; then
    fail "Docker is unavailable. Is Docker Desktop running?"
fi

pass "Docker is available"

# Start infrastructure
if ! docker compose -f "$COMPOSE_FILE" up -d; then
    fail "Failed to start infrastructure"
fi

pass "Infrastructure startup requested"

# Wait for PostgreSQL to become ready
echo
echo "Checking PostgreSQL..."

for attempt in {1..15}; do
    if docker exec cloudrack-postgres \
        pg_isready -U cloudrack -d cloudrack >/dev/null 2>&1; then
        pass "PostgreSQL is ready"
        break
    fi

    if [ "$attempt" -eq 15 ]; then
        fail "PostgreSQL did not become ready"
    fi

    sleep 2
done

# Wait for SeaweedFS to respond
echo
echo "Checking SeaweedFS..."

for attempt in {1..15}; do
    HTTP_CODE=$(curl -s -o /dev/null -w "%{http_code}" \
        http://localhost:8333/ || true)

    if [[ "$HTTP_CODE" == "200" || "$HTTP_CODE" == "403" ]]; then
        pass "SeaweedFS is responding"
        break
    fi

    if [ "$attempt" -eq 15 ]; then
        fail "SeaweedFS did not become ready"
    fi

    sleep 2
done
# Test SeaweedFS S3 upload and download
echo
echo "Testing SeaweedFS object storage..."

TMP_DIR=$(mktemp -d)
TEST_FILE="$TMP_DIR/test.txt"
DOWNLOADED_FILE="$TMP_DIR/downloaded.txt"
OBJECT_KEY="preflight-test-$$.txt"

# Always clean up, even if a test fails
cleanup() {
    aws --profile cloudrack \
        --endpoint-url http://localhost:8333 \
        s3 rm "s3://cloudrack-files/$OBJECT_KEY" \
        >/dev/null 2>&1 || true

    rm -rf "$TMP_DIR"
}

trap cleanup EXIT

# Create a temporary test file
printf "CloudRack storage integration test\n" > "$TEST_FILE"

# Upload
if aws --profile cloudrack \
    --endpoint-url http://localhost:8333 \
    s3 cp "$TEST_FILE" "s3://cloudrack-files/$OBJECT_KEY" \
    >/dev/null; then
    pass "S3 upload successful"
else
    fail "S3 upload failed"
fi

# Download
if aws --profile cloudrack \
    --endpoint-url http://localhost:8333 \
    s3 cp "s3://cloudrack-files/$OBJECT_KEY" "$DOWNLOADED_FILE" \
    >/dev/null; then
    pass "S3 download successful"
else
    fail "S3 download failed"
fi

# Compare original and downloaded files
if cmp -s "$TEST_FILE" "$DOWNLOADED_FILE"; then
    pass "File integrity verified"
else
    fail "Downloaded file differs from original"
fi

