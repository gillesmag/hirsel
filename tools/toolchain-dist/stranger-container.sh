#!/bin/bash
set -euo pipefail

mode=$1
shift
case "$mode" in
    init)
        mkdir "$HOME" "$HOME/project"
        test -z "$(ls -A "$HOME/project")"
        test -z "$(ls -A "$HOME" | grep -Fxv project)"
        test -z "$(ls -A "$(brew --cellar)")"
        ;;
    curl)
        if [[ -d /candidate ]]; then
            export HIRSEL_CANDIDATE=/candidate HIRSEL_DOWNLOAD_BASE=file:///candidate/release
        fi
        curl -q -fsSL "$1" | env HIRSEL_VERSION="$2" sh
        ;;
    brew)
        if [[ -f /gate/hirsel.rb ]]; then
            brew tap-new --no-git hirsel-lang/tap
            install -m 644 /gate/hirsel.rb "$(brew --repository hirsel-lang/tap)/Formula/hirsel.rb"
        else
            brew tap hirsel-lang/tap
            git -C "$(brew --repository hirsel-lang/tap)" rev-parse HEAD
        fi
        brew install hirsel-lang/tap/hirsel
        ;;
    hirsel)
        if [[ -x "$HOME/.hirsel/bin/hirsel" ]]; then
            source "$HOME/.hirsel/env"
            if [[ -d /candidate ]]; then
                export HIRSEL_CANDIDATE=/candidate
                export PATH="/candidate/bin:$PATH"
            fi
        fi
        exec hirsel "$@"
        ;;
    *) exit 2 ;;
esac
