# Runs a program and records it with macOS's `sample`, which has to be told its process:
#     record.sh <folder> <program> [arguments]
# Leaves in the folder `report.txt`, if there is something to say, and `log.txt`, with what
# `sample` says of itself. The program ends by itself, or when the input of this ends: that is
# how the plugin says that it is enough, since a kill would also end `sample`, before it
# writes. 127 is that there is no `sample`.
folder=$1
shift
command -v sample >/dev/null 2>&1 || exit 127
exec 3<&0
"$@" </dev/null &
program=$!
# Asked to end, and then made to.
{ read -r _ <&3; kill $program; sleep 3; kill -9 $program; } >/dev/null 2>&1 &
# Each millisecond, for an hour at most, and until the program ends.
sample $program 3600 1 -mayDie -fullPaths -file "$folder/report.txt" >"$folder/log.txt" 2>&1
# What the program started and left behind ends too: the IDE sees that this is over only when
# nobody has its output any more. All of it is in the group of this script, which the IDE
# starts in one of its own; in that of someone else only the program is ended.
group=0
[ "$(ps -o pgid= -p $$ | tr -d ' ')" = $$ ] || group=$program
trap '' TERM
kill $group 2>/dev/null
# Three seconds for the program to do it; what it left behind has only what is left of them.
left=30
while [ $left -gt 0 ] && kill -0 $program 2>/dev/null; do
    sleep 0.1
    left=$((left - 1))
done
# With the group goes this script too, without an exit code.
kill -9 $group 2>/dev/null
exit 0
