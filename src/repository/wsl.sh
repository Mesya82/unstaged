export LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE

temp=$(mktemp -d /tmp/unstaged-XXXXXXXX) || exit 1
trap 'rm -rf -- "$temp"' EXIT

source_path() {
    [[ -e "$1" ]] || return 44
    file=$(realpath -e -- "$1" && printf '.') || return 1
    file=${file%$'\n.'}
    case "$file" in
        "${PWD%/}/"*) [ -f "$file" ] ;;
        *) return 1 ;;
    esac
}

run_request() {
    cd -P -- "$directory" || return 1
    case "$operation" in
        git)
            # Limit temporary files even if Git or a filter generates unexpectedly large output.
            (set +o posix; ulimit -f "${arguments[0]}" && timeout --kill-after=1s 30s git "${arguments[@]:1}" </dev/null)
            ;;
        untracked_source)
            if [[ -L "${arguments[0]}" ]]; then
                readlink -n -- "${arguments[0]}"
            else
                source_path "${arguments[0]}" || return $?
                [[ $(stat -c '%s' -- "$file") -le ${arguments[1]} ]] || return 1
                head -c "${arguments[1]}" -- "$file"
            fi
            ;;
        source)
            source_path "${arguments[0]}" || return $?
            head -c "${arguments[1]}" -- "$file"
            ;;
        revision)
            if [[ ! -e "${arguments[0]}" && ! -L "${arguments[0]}" ]]; then
                return 44
            fi
            stat -c '%d:%i:%f:%s:%y:%z' -- "${arguments[0]}"
            ;;
        source_revision)
            source_path "${arguments[0]}" || return $?
            stat -c '%d:%i:%f:%s:%y:%z' -- "$file"
            ;;
        *) return 64 ;;
    esac
}

# NUL-framed arguments can contain whitespace, newlines and shell syntax.
while IFS= read -r -d '' directory; do
    IFS= read -r -d '' operation || exit 1
    IFS= read -r -d '' count || exit 1
    [[ "$count" =~ ^[0-9]{1,5}$ ]] || exit 1
    arguments=()
    for ((i = 0; i < count; i++)); do
        IFS= read -r -d '' argument || exit 1
        arguments+=("$argument")
    done
    run_request >"$temp/out" 2>"$temp/err"
    code=$?
    sizes=$(stat -c '%s' -- "$temp/out" "$temp/err") || exit 1
    out_size=${sizes%%$'\n'*}
    err_size=${sizes##*$'\n'}
    ((err_size <= 4096)) || err_size=4096
    printf '%s %s %s\n' "$code" "$out_size" "$err_size" || exit 1
    if ((out_size > 0)); then cat -- "$temp/out" || exit 1; fi
    if ((err_size > 0)); then head -c "$err_size" -- "$temp/err" || exit 1; fi
done
