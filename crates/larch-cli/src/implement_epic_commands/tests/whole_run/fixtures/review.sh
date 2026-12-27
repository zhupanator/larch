#!/bin/sh
# The fake panel's review call (#9210 rule 3): `review.sh <program> <panel>`
# then the CLI's own arguments. Each call takes the first line of
# `<panel>/<program>.script` (`answer` when none is left): `answer`, an
# answer in form for the staged role; `answer <file>`, the body in
# `<panel>/<file>`; `fail`, an error and exit 1; `timeout`, a sleep past
# the watchdog; `lose`, a resumed session that is gone. A first call prints
# a new session id and a later one resumes it; every answer reports usage.
# A whole run makes many such calls, so the script reads and joins with the
# shell's builtins alone: a program for each `cat` or `sed` was most of a
# run's work (#9491).
program=$1
panel=$2
shift 2
nl='
'
# `$text`: standard input's lines, or nothing when it can't be read.
slurp() {
  text=
  while IFS= read -r line || [ -n "$line" ]; do text=$text$line$nl; done
  text=${text%"$nl"}
}
# `$text`: the lines of the file `$1`, or nothing when there is none.
load() {
  text=
  if [ -f "$1" ]; then slurp < "$1"; fi
}
# `$n`: one more than the count in the file `$1`, which it becomes.
next() {
  load "$1"
  n=$((${text:-0} + 1))
  echo "$n" > "$1"
}
# `$stage`: the staging directory the prompt `$1` names, if none is found yet.
find_stage() {
  rest=$1$nl
  while [ -z "$stage" ] && [ -n "$rest" ]; do
    case "${rest%%"$nl"*}" in
    "Read "*"/brief.md first"*)
      stage=${rest%%"$nl"*}
      stage=${stage#Read }
      stage=${stage%/brief.md first*}
      ;;
    esac
    rest=${rest#*"$nl"}
  done
}
slurp
input=$text
# Claude is two reviewers: a call of a Sonnet model is `sonnet`'s, and any
# other stays `claude`'s.
if [ "$program" = claude ]; then
  case " $* " in *" --model claude-sonnet-"*) program=sonnet ;; esac
fi
load "$panel/$program.script"
step=${text%%"$nl"*}
if [ -n "$step" ]; then
  left=${text#"$step"}
  printf '%s' "${left#"$nl"}${left:+$nl}" > "$panel/$program.script"
else
  step=answer
fi
resumed=
out=
prev=
for argument in "$@"; do
  case "$prev" in
  --resume) resumed=$argument ;;
  --output-last-message) out=$argument ;;
  esac
  prev=$argument
done
if [ "$program $1 $2" = "codex exec resume" ]; then resumed=$3; fi
stage=
for argument in "$input" "$@"; do find_stage "$argument"; done
echo "$program ${resumed:-new} $step $stage" >> "$panel/reads"
case "$step" in
fail)
  echo "error: the reviewer's server hung up" >&2
  exit 1
  ;;
timeout)
  sleep 60
  exit 1
  ;;
lose)
  if [ -n "$resumed" ]; then
    echo "error: no such session: $resumed" >&2
    exit 1
  fi
  ;;
esac
if [ -n "$resumed" ]; then
  id=$resumed
else
  next "$panel/$program.count"
  case "$program" in
  codex) id=$(printf '0199a213-81c0-7800-8aa1-%012d' "$n") ;;
  sonnet) id=$(printf '5e4d3c2b-1a0f-4e9d-8c7b-%012d' "$n") ;;
  *) id=$(printf '4d3c2b1a-0f9e-4d8c-a7b6-%012d' "$n") ;;
  esac
fi
# `$items`: the numbers of the file `$1`'s `## <n>. ` items, space-separated.
numbers() {
  items=
  while IFS= read -r line; do
    case "$line" in
    "## "[0-9]*". "*)
      item=${line#"## "}
      item=${item%%.*}
      case "$item" in
      *[!0-9]*) ;;
      *) items="$items${items:+ }$item" ;;
      esac
      ;;
    esac
  done < "$1"
}
case "$step" in
"answer "*)
  load "$panel/${step#answer }"
  body=$text
  ;;
*)
  case "$stage" in
  */review-check-*)
    numbers "$stage/findings.md"
    settled=
    for item in $items; do settled="$settled${settled:+,}$item"; done
    body="settled: ${settled:-none}
later: none
blocking: 0   not blocking: 0"
    ;;
  */review-discuss-*)
    numbers "$stage/thread.md"
    body=
    kept=0
    for item in $items; do
      body="$body## $item. keep: fine${nl}severity: blocking$nl"
      kept=$((kept + 1))
    done
    body="${body}keep: $kept   drop: 0   amend: 0"
    ;;
  */review-sort-*)
    # The judge keeps every claim of its brief.
    body=
    while IFS= read -r line; do
      case "$line" in
      "## B"[0-9]*)
        line=${line#"## "}
        body="$body${body:+$nl}${line%% *} | KEEP | harm | the fake judge keeps it"
        ;;
      esac
    done < "$stage/brief.md"
    ;;
  */review-review-*)
    body="result: none
blocking: 0   not blocking: 0"
    ;;
  *)
    body="result: agreed"
    ;;
  esac
  ;;
esac
heads=
case "$stage" in */review-sort-*) judge=1 ;; *) judge= ;; esac
if [ -z "$judge" ] && [ -f "$stage/heads" ] && [ "${body#heads:}" = "$body" ]; then
  load "$stage/heads"
  for head in $text; do heads="$heads${heads:+,}$head"; done
  heads="heads: $heads$nl"
fi
if [ -n "$judge" ]; then
  answer=$body
else
  answer=$(printf '<<<IMPLEMENT-EPIC-ANSWER\n%s%s\nIMPLEMENT-EPIC-ANSWER>>>' "$heads" "$body")
fi
case "$program" in
codex)
  # A thread's usage is its running total: one turn's more at each call.
  next "$panel/$id.turns"
  turns=$n
  printf '%s\n' "$answer" > "$out"
  printf '{"type":"thread.started","thread_id":"%s"}\n' "$id"
  printf '{"type":"turn.completed","usage":{"input_tokens":%s,"cached_input_tokens":%s,"output_tokens":%s}}\n' $((turns * 120)) $((turns * 20)) $((turns * 30))
  ;;
*)
  # The one program a call still runs escapes the answer for JSON.
  escaped=$(printf '%s\n' "$answer" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g')$nl
  text=
  while [ -n "$escaped" ]; do
    text="$text${text:+\\n}${escaped%%"$nl"*}"
    escaped=${escaped#*"$nl"}
  done
  if [ "$program" = sonnet ]; then
    usage='{"input_tokens":40,"output_tokens":10}'
  else
    usage='{"input_tokens":50,"output_tokens":20}'
  fi
  printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s","usage":%s}\n' "$text" "$id" "$usage"
  ;;
esac
