export LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE

temp=$(mktemp -d /tmp/unstaged-XXXXXXXX) || exit 1
trap 'rm -rf -- "$temp"' EXIT
printf 'unstaged-wsl 1\n' || exit 1

source_path() {
    [[ -e "$1" ]] || return 44
    file=$(realpath -e -- "$1" && printf '.') || return 1
    file=${file%$'\n.'}
    case "$file" in
        "${PWD%/}/"*) [ -f "$file" ] ;;
        *) return 1 ;;
    esac
}

bounded_output() {
    head -c "$1"
    cat >/dev/null
}

run_request() {
    if ! cd -P -- "$directory"; then
        helper_failed=1
        return 1
    fi
    case "$operation" in
        git|git_write)
            if ! type -P git >/dev/null; then
                printf 'Git is unavailable on the worktree host. Install Git or add it to PATH.\n' >&2
                helper_failed=1
                return 1
            fi
            if [[ "$operation" == git_write ]]; then
                # Bound command output without limiting files Git writes into the worktree.
                {
                    printf '%s' "${arguments[1]}" | git "${arguments[@]:2}" 2>&3 |
                        bounded_output "$((arguments[0] * 1024))"
                    exit "${PIPESTATUS[1]}"
                } 3>&1 1>&4 | bounded_output 4097 >&2
                return "${PIPESTATUS[0]}"
            fi
            # Limit temporary files even if Git or a filter generates unexpectedly large output.
            (set +o posix; ulimit -f "${arguments[0]}" && GIT_ALLOW_PROTOCOL= timeout --kill-after=1s 30s git "${arguments[@]:1}" </dev/null)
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
    helper_failed=0
    run_request >"$temp/out" 2>"$temp/err" 4>&1
    code=$?
    # Keep helper failures distinct from every possible Git exit code.
    if ((helper_failed)); then code=-1; fi
    sizes=$(stat -c '%s' -- "$temp/out" "$temp/err") || exit 1
    out_size=${sizes%%$'\n'*}
    err_size=${sizes##*$'\n'}
    err_truncated=0
    if ((err_size > 4096)); then
        err_size=4096
        err_truncated=1
    fi
    printf '%s %s %s %s\n' "$code" "$out_size" "$err_size" "$err_truncated" || exit 1
    if ((out_size > 0)); then cat -- "$temp/out" || exit 1; fi
    if ((err_size > 0)); then head -c "$err_size" -- "$temp/err" || exit 1; fi
done
