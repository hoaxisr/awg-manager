#!/bin/bash
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"

cd "$PROJECT_ROOT/frontend"

echo "Installing dependencies..."
npm ci

echo "Building frontend..."
npm run build:split
node ../scripts/split-ui.mjs . --check

echo "Frontend build complete: frontend/build/"
