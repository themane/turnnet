#!/bin/sh
# Puts the hand-test page and the built SDK on the branch `gh-pages`, which
# GitHub Pages serves to everyone. Run ../build.sh first. The branch holds
# one commit and nothing else of the repository.
set -eu
cd "$(dirname "$0")/.."
site=$(mktemp -d)
mkdir -p "$site/sdk/wasm"
cp hand-test/index.html hand-test/hand-test.js "$site/"
cp js/dist/*.js "$site/sdk/"
cp js/dist/wasm/*.js js/dist/wasm/*.wasm "$site/sdk/wasm/"
touch "$site/.nojekyll"
if grep -rqaF "$HOME" "$site"; then
  echo "the build names folders of this machine; run build.sh again" >&2
  exit 1
fi
export GIT_DIR="$(git rev-parse --absolute-git-dir)" GIT_INDEX_FILE="$site.index"
git --work-tree="$site" add -A -f "$site"
commit=$(git commit-tree "$(git write-tree)" -m "Hand-test page of the web SDK

Built from bindings/web by hand-test/publish.sh.

Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>")
git ls-tree -r --name-only "$commit"
git push --force origin "$commit:refs/heads/gh-pages"
