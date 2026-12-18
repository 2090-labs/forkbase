#!/bin/sh
# Builds what agents read from the docs. Run it after changing any page in docs/ or skills/.
#
# - skills/forkbase/references/<page>.md: a copy of each docs page, so the skill pack carries every fact
#   (recipes.md there is written by hand and is not touched);
# - docs/llms-full.txt: every page, the recipes and the three skills in one file.
#
# The server embeds both (/skills/..., /llms-full.txt), so rebuild before building Forkbase.
set -eu
cd "$(dirname "$0")"
PAGES="getting-started cloud concepts agent-setup auth rest graphql migrations vault advisors realtime storage vectors memory agents guardrails chat jobs evals gateway accounts mcp observability sdks dashboard
configuration cli requirements install docker http-reference self-hosting branches troubleshooting skills frameworks frameworks/langgraph frameworks/openai-agents frameworks/ai-sdk frameworks/claude-agent-sdk frameworks/mastra"
REFS=../skills/forkbase/references
mkdir -p "$REFS"
for f in $PAGES; do
  mkdir -p "$(dirname "$REFS/$f.md")"
  # links between pages stay as they are (same folder); links out of docs/ point at the repository
  sed -e 's#](\.\./LICENSE)#](https://github.com/2090-labs/forkbase/blob/main/LICENSE)#g' \
      -e 's#](\.\./skills/\([a-z-]*\)/SKILL\.md)#](../../\1/SKILL.md)#g' \
      -e 's#](\.\./llms\.txt)#](https://github.com/2090-labs/forkbase/blob/main/llms.txt)#g' \
      "$f.md" > "$REFS/$f.md.tmp"
  { printf '<!-- Generated from docs/%s.md by docs/build-llms.sh: edit that file, not this one. -->\n\n' "$f"
    cat "$REFS/$f.md.tmp"; } > "$REFS/$f.md"
  rm "$REFS/$f.md.tmp"
done

out=llms-full.txt
{
  printf '# Forkbase documentation (all pages)\n\n'
  printf 'Generated from docs/*.md and skills/ by docs/build-llms.sh. Source: https://github.com/2090-labs/forkbase\n'
  for f in $PAGES; do
    printf '\n\n---\n<!-- docs/%s.md -->\n\n' "$f"
    cat "$f.md"
  done
  printf '\n\n---\n<!-- skills/forkbase/references/recipes.md -->\n\n'
  cat "$REFS/recipes.md"
  for s in forkbase forkbase-agent forkbase-setup; do
    printf '\n\n---\n<!-- skills/%s/SKILL.md -->\n\n' "$s"
    cat "../skills/$s/SKILL.md"
  done
} > "$out"
echo "wrote docs/$out ($(wc -c < "$out" | tr -d ' ') bytes) and $(ls "$REFS" | wc -l | tr -d ' ') references"
