#!/bin/sh
# One local attempt. Only the worker selects the phase and language.
set -eu
cd /work
if [ "$#" = 0 ]; then
    IFS=' ' read -r phase language limit || exit 0
    # Also bound the lifetime of the wrapper if its worker disappears.
    # The worker has a shorter transport watchdog. Neither awards a TLE.
    ceiling=75
    if [ "$phase" = stress ]; then ceiling=210; fi
    exec timeout -s KILL "$ceiling" /local.sh "$phase" "$language" "$limit"
fi
phase=$1
language=$2
limit=$3
case "$language" in
    cpp) source=main.cpp; set -- ./program ;;
    rust) source=main.rs; set -- ./program ;;
    python) source=main.py; set -- python3 -u program.pyc ;;
    java) source=Main.java; set -- java -cp program Main ;;
    *) exit 125 ;;
esac

# The last field of a one-shot request is a base64 stream ending at EOF.
# The stress pipe stays open for subsequent binary input frames.
if [ "$phase" = stress ]; then
    IFS= read -r code
    printf '%s' "$code" | base64 -d > "$source"
else
    IFS= read -r input
    printf '%s' "$input" | base64 -d > stdin
    if [ "$phase" = run ]; then
        base64 -d > program
        chmod 500 program
    else
        base64 -d > "$source"
    fi
fi

if [ "$language" = python ]; then ln -s program program.pyc; fi
if [ "$phase" != run ]; then
    # One deadline for the complete build, including Java packaging.
    built=true
    cjr-meter --limit 20 /bin/sh -ec '
        case "$1" in
            cpp) exec g++ -std=c++20 -O2 main.cpp -o program ;;
            rust) exec rustc -O main.rs -o program ;;
            java) mkdir classes
                  javac -proc:none -d classes Main.java
                  exec jar cf program -C classes . ;;
            python) exec python3 -c "import py_compile; py_compile.compile(\"main.py\", cfile=\"program\", doraise=True)" ;;
        esac
    ' compiler "$language" </dev/null 3>build-usage >build-log 2>&1 || built=false
    if grep -q '"timed_out":true' build-usage; then
        echo 'Compilation exceeded its 20 second limit' >build-log
        built=false
    elif [ "$built" = true ] && [ "$(wc -c < program)" -gt 12582912 ]; then
        echo 'Compiled program exceeds 12 MiB' >build-log
        built=false
    fi
    if [ "$built" = false ]; then
        tail -c 8192 build-log | jq -Rsc '{runner_status:"success", compilation_failed:true,user_exit_code:null,stdout:"",stderr:.}'
        exit 0
    fi
    if [ "$phase" = build ]; then
        # Return just one opaque file, never an archive to extract on the host.
        printf 'CJR-BUILD\n'
        exec cat program
    fi
    if [ "$phase" = stress ]; then
        exec cjr-meter --session "$limit" "$@"
    fi
fi

mkfifo stream
tee output <stream >&2 &
reader=$!
code=0
cjr-meter --limit "$limit" "$@" <stdin 3>usage >stream 2>error || code=$?
wait "$reader"
[ -s usage ] || exit 125
printf '{"runner_status":"success","compilation_failed":false,"user_exit_code":%s,"usage":' "$code"
cat usage
printf ',"output_truncated":'
if [ "$(wc -c <output)" -gt 65536 ]; then printf true; else printf false; fi
printf ',"stdout":'
tail -c 65536 output | jq -Rs .
printf ',"stderr":'
tail -c 65536 error | jq -Rs .
printf '}\n'
