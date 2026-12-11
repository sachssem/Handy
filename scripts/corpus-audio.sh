#!/usr/bin/env bash
# fork(voice-control): back up and fetch the bench recordings.
#
# The recordings and context files under bench/corpus are the user's voice and
# text. The public fork ignores them, so they live in a private repository.
# Its git directory is bench/corpus-audio.git in the main checkout and its
# work tree is bench/corpus: the files stay where the bench reads them, and
# there is no second copy.
#
#   scripts/corpus-audio.sh push   commit new, changed and deleted recordings and push them
#   scripts/corpus-audio.sh pull   fetch the recordings (sets the repository up on a new machine)
set -euo pipefail

REMOTE="https://github.com/sachssem/handy-bench-corpus.git"

# The recordings exist in the main checkout only, also when a worktree calls this.
main="$(git -C "$(dirname "$0")" worktree list --porcelain | sed -n '1s/^worktree //p')"
git_dir="$main/bench/corpus-audio.git"
work_tree="$main/bench/corpus"

corpus_git() {
  git --git-dir="$git_dir" --work-tree="$work_tree" "$@"
}

case "${1:-}" in
  push)
    [ -d "$git_dir" ] || {
      echo "No $git_dir yet: run 'scripts/corpus-audio.sh pull' first." >&2
      exit 1
    }
    corpus_git add -- ':(glob)**/*.wav' ':(glob)**/context.toml'
    if corpus_git diff --cached --quiet; then
      echo "Nothing new to commit."
    else
      corpus_git commit -q -m "corpus: recordings of $(date +%F)"
      corpus_git show --stat --format='%h %s' HEAD | tail -n 3
    fi
    corpus_git push -q -u origin main
    ;;
  pull)
    if [ -d "$git_dir" ]; then
      corpus_git pull -q --ff-only origin main
    else
      corpus_git init -q -b main
      # Only the recordings are tracked here; the manifests belong to the fork.
      corpus_git config status.showUntrackedFiles no
      corpus_git remote add origin "$REMOTE"
      corpus_git fetch -q origin
      corpus_git checkout -q -B main origin/main
    fi
    ;;
  *)
    sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
