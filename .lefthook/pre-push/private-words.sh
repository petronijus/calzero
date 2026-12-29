#!/bin/sh
# What a push sends out has none of the words in private/words.txt. A script
# and not a `run:` in lefthook.yml: lefthook skips those when HEAD changes no
# file against its upstream, whatever is pushed (a tag, another branch).
exec tools/dev/private-words.py --push "$1"
