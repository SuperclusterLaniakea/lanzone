#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --workspace
cargo build -q -p lanzone-cli
python scripts/e2e_test.py quic
python scripts/e2e_test.py tcp
python scripts/media_e2e_test.py
python scripts/phase7_e2e_test.py
python scripts/share_e2e_test.py
python scripts/resume_e2e_test.py
python scripts/manual_peer_e2e_test.py
python scripts/mdns_e2e_test.py
python scripts/full_matrix_e2e_test.py
