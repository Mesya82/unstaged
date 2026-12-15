set -e
export LC_ALL=C GIT_OPTIONAL_LOCKS=0 GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE

# Only handshake messages are sent to the caller's stdout.
exec 3>&1 1>&2
expected=$1
before=$2
target=$3
shift 3
operation_markers=("$@")
root=$PWD
absolute_git_path() {
    local reply
    reply=$(git rev-parse "$@" && printf '.') || return
    REPLY=${reply%$'\n.'}
}
absolute_git_path --path-format=absolute --git-path index; index=$REPLY
absolute_git_path --path-format=absolute --git-path HEAD; head=$REPLY
absolute_git_path --absolute-git-dir; gitdir=$REPLY
absolute_git_path --path-format=absolute --git-common-dir; common=$REPLY
if [[ $(git config --local --get extensions.refStorage || :) == reftable ]]; then
    printf 'Fast-forward checkout requires a repository with file-based Git refs.\n'
    exit 1
fi
index_lock=$index.lock
journal=$(mktemp -d "${index%/*}/unstaged-checkout.XXXXXXXX")
scratch=$journal/worktree
holding=
install_device=
locked=false
applying=false
index_written=false
index_present=false
committed=false
retain_journal=false
paths=()
new_modes=()
originals=()
moved=()
installed=()
created_dirs=()
removed_dirs=()
sparse_enabled=false

exists() {
    [[ -e $1 || -L $1 ]]
}

parents_are_directories() {
    local parent=$1
    while [[ $parent == */* ]]; do
        parent=${parent%/*}
        [[ -d $parent && ! -L $parent ]] || return 1
    done
}

same_file() {
    local path=$1 saved=$2
    if [[ -L $saved ]]; then
        [[ -L $path ]] && cmp -s <(readlink -- "$path") <(readlink -- "$saved")
    else
        [[ -f $path && ! -L $path ]] &&
            [[ -x $path && -x $saved || ! -x $path && ! -x $saved ]] && cmp -s -- "$path" "$saved"
    fi
}

same_entry() {
    if [[ -L $1 && -L $2 ]]; then
        local first second
        first=$(stat -c '%d:%i' -- "$1") && second=$(stat -c '%d:%i' -- "$2") && [[ $first == "$second" ]]
    else
        [[ ! -L $1 && ! -L $2 && $1 -ef $2 ]]
    fi
}

same_device() {
    local path=$1 parent=. device
    if [[ $path == */* ]]; then parent=${path%/*}; fi
    parents_are_directories "$path" && device=$(stat -c '%d' -- "$parent") && [[ $device == "$install_device" ]]
}

restore_path() {
    local saved=$1 path=$2
    parents_are_directories "$path" || return 1
    if [[ -d $saved && ! -L $saved ]]; then
        same_device "$path" && mv -nT -- "$saved" "$path" && ! exists "$saved"
    else
        ln -PT -- "$saved" "$path"
    fi
}

restore() {
    local failed=0 path saved i
    # Undo only live writes made by the installer. Preserve a replacement or
    # an in-place edit even when it occupies a path we published.
    for i in "${!installed[@]}"; do
        path=${paths[i]}
        same_device "$path" && exists "$path" || continue
        same_entry "$path" "$holding/incoming-$i" && same_file "$path" "$scratch/$path" || continue
        saved=$holding/undo-$i
        if ! mv -T -- "$path" "$saved"; then
            failed=1
        elif ! same_entry "$saved" "$holding/incoming-$i" || ! same_file "$saved" "$scratch/$path"; then
            restore_path "$saved" "$path" || failed=1
        fi
    done
    for ((i=${#created_dirs[@]}-1; i>=0; i--)); do
        path=${created_dirs[i]}
        if parents_are_directories "$path" && [[ -d $path && ! -L $path ]]; then
            rmdir -- "$path" 2>/dev/null || :
        fi
    done
    for ((i=${#removed_dirs[@]}-1; i>=0; i--)); do
        path=${removed_dirs[i]}
        parents_are_directories "$path" && [[ ! -L $path ]] && mkdir -p -- "$path" || failed=1
    done
    for i in "${!moved[@]}"; do
        restore_path "$holding/original-$i" "${paths[i]}" || failed=1
    done
    if $index_written; then
        if $index_present; then
            mv -f -- "$journal/original-index" "$index" || failed=1
        else
            rm -f -- "$index" || failed=1
        fi
    fi
    return "$failed"
}

cleanup() {
    local result=$? i
    if $applying && ! $committed && ! $retain_journal && ! restore; then
        retain_journal=true
    fi
    if $committed; then
        for i in "${!moved[@]}"; do
            if ! same_file "$holding/original-$i" "$journal/original-$i"; then
                retain_journal=true
            fi
        done
    fi
    if $retain_journal; then
        printf 'The saved checkout files are in %s.\n' "${holding:-$journal}"
        result=1
    else
        if [[ -n $holding && $holding != "$journal/install" ]]; then
            rm -rf -- "$holding" || result=1
        fi
        rm -rf -- "$journal" || result=1
    fi
    if $locked; then
        rm -f -- "$index_lock" || result=1
    fi
    exit "$result"
}
trap cleanup EXIT

IFS= read -r size
[[ $size =~ ^[0-9]+$ ]]
head -c "$size" > "$journal/changes"

if ! (set -o noclobber; : > "$index_lock"); then
    printf 'Another Git operation owns the index. Try Pull again after it completes.\n'
    exit 1
fi
locked=true

check_branch() {
    [[ $(git symbolic-ref --quiet HEAD) == "$expected" && $(git rev-parse --verify HEAD) == "$before" ]] && return
    printf 'The checked-out branch changed before the fast-forward.\n'
    exit 1
}
check_branch
printf 'index-locked\n' >&3
IFS= read -r decision && [[ $decision == apply ]] || exit 1
check_branch
if [[ ! -e $head.lock ]]; then
    printf 'Git did not reserve the checked-out branch for the fast-forward. Try Pull again.\n'
    exit 1
fi
check_operation() {
    local state
    for state in "${operation_markers[@]}"; do
        if [[ -e $gitdir/$state ]]; then
            printf 'Finish the current Git operation before pulling.\n'
            exit 1
        fi
    done
}
check_worktree() {
    check_operation
    git -c core.fsmonitor=false status --porcelain=v2 -z --no-show-stash --untracked-files=normal --ignore-submodules=none > "$journal/status"
    if [[ -s $journal/status ]]; then
        printf 'The index or worktree changed before the fast-forward. Review Changes and try again.\n'
        exit 1
    fi
}
check_worktree

if [[ -f $index ]]; then
    index_present=true
    cp -p -- "$index" "$journal/original-index"
    cp -p -- "$index" "$journal/next-index"
    GIT_INDEX_FILE="$journal/next-index" git -c core.splitIndex=false update-index --no-split-index
else
    GIT_INDEX_FILE="$journal/next-index" git read-tree "$before"
fi
GIT_INDEX_FILE="$journal/next-index" git -c core.fsmonitor=false -c core.splitIndex=false update-index --refresh
GIT_INDEX_FILE="$journal/next-index" git -c core.fsmonitor=false read-tree -n -m -u --no-recurse-submodules "$before" "$target"

# Freeze the sparse rules used during checkout. Pending rules could remove an
# unchanged path outside the incoming tree diff and its rollback journal.
mkdir -p -- "$journal/git/info" "$scratch"
printf 'ref: %s\n' "$expected" > "$journal/git/HEAD"
printf '%s/\n' "${common%/}" > "$journal/git/commondir"
if [[ -f $gitdir/config.worktree ]]; then
    cp -- "$gitdir/config.worktree" "$journal/git/config.worktree"
fi
shadow_git() {
    GIT_DIR="$journal/git" GIT_COMMON_DIR="$common" GIT_WORK_TREE="$scratch" GIT_INDEX_FILE="$journal/next-index" git "$@"
}
git config --includes --null --list > "$journal/live-config"
shadow_git config --includes --null --list > "$journal/checkout-config"
if ! cmp -s -- "$journal/live-config" "$journal/checkout-config"; then
    printf 'The checked-out branch uses conditional Git configuration that cannot be preserved during Pull.\n'
    exit 1
fi
# Filters need the live project files while Git writes to the private worktree.
filter_config=()
while IFS= read -r -d '' entry; do
    key=${entry%%$'\n'*}
    case "$key" in
        filter.*.clean|filter.*.smudge|filter.*.process)
            [[ $entry == *$'\n'* ]] || continue
            command=${entry#*$'\n'}
            if [[ -n $command ]]; then
                command=$'cd -- "$UNSTAGED_FILTER_ROOT" >/dev/null || exit\nexport GIT_WORK_TREE="$UNSTAGED_FILTER_ROOT"\n'"$command"
            fi
            filter_config+=(-c "$key=$command")
            ;;
    esac
done < "$journal/live-config"
rm -f -- "$journal/live-config" "$journal/checkout-config"

# The rollback journal covers a fast-forward tree checkout. Branch-specific
# validation flags apply, while custom merge strategies require wider writes.
merge_options_key=branch.${expected#refs/heads/}.mergeOptions
branch_options=$(git config --get "$merge_options_key" || :)
if [[ -n $branch_options ]]; then
    read -r -d '' -a merge_options <<< "$branch_options" || :
    for option in "${merge_options[@]}"; do
        case "$option" in
            --verify-signatures|--no-verify-signatures|--ff|--no-ff|--ff-only|--commit|--no-commit|\
            --stat|--no-stat|--summary|--no-summary|--log|--no-log|--log=[0-9]*|--quiet|--verbose|\
            --edit|--no-edit|-e|--signoff|--no-signoff|--squash|--no-squash|--autostash|--no-autostash|\
            --overwrite-ignore|--no-overwrite-ignore|--gpg-sign|--gpg-sign=*|--no-gpg-sign|-S|-S?*) ;;
            *) printf 'The branch has merge options that the fast-forward checkout cannot apply.\n'; exit 1 ;;
        esac
    done
fi
if [[ $(git config --type=bool --get core.sparseCheckout || :) == true ]]; then
    sparse_enabled=true
    sparse=$journal/git/info/sparse-checkout
    if [[ ! -f $gitdir/info/sparse-checkout ]]; then
        printf 'The sparse checkout rules are missing. Reapply the rules before pulling.\n'
        exit 1
    fi
    cp -- "$gitdir/info/sparse-checkout" "$sparse"
    git ls-files -t -z > "$journal/index-paths"
    while IFS= read -r -d '' row; do
        printf '%s\0' "${row:2}" >&4
        if [[ $row != 'S '* ]]; then printf '%s\0' "${row:2}" >&5; fi
    done < "$journal/index-paths" 4> "$journal/all-paths" 5> "$journal/present-paths"
    shadow_git sparse-checkout check-rules -z < "$journal/all-paths" > "$journal/rule-paths"
    if ! cmp -s -- "$journal/present-paths" "$journal/rule-paths"; then
        printf 'The sparse checkout rules and index differ. Run git sparse-checkout reapply before pulling.\n'
        exit 1
    fi
fi

seed_attributes() {
    local directory=$1 file
    for file in .gitattributes .gitignore; do
        if [[ -f $directory/$file && ! -L $directory/$file && ! -e $scratch/$directory/$file ]]; then
            mkdir -p -- "$scratch/$directory"
            cp -a -- "$directory/$file" "$scratch/$directory/$file"
        fi
    done
}
seed_attributes .
while IFS= read -r -d '' header && IFS= read -r -d '' path; do
    old_mode=${header:1:6}
    new_mode=${header:8:6}
    # A non-recursive merge only changes the index for an existing gitlink.
    [[ $old_mode:$new_mode == 160000:160000 ]] && continue
    case "$path" in
        /*|..|../*|*/../*|*/..) printf 'Invalid checkout path.\n'; exit 1 ;;
    esac
    if [[ ${OSTYPE-} == msys* || ${OSTYPE-} == cygwin* ]]; then
        case "$path" in *:*|*\\*) printf 'Invalid Windows checkout path.\n'; exit 1 ;; esac
    fi
    case "/$path/" in
        */.[gG][iI][tT]/*) printf 'Invalid checkout path.\n'; exit 1 ;;
    esac
    i=${#paths[@]}
    paths+=("$path")
    new_modes+=("$new_mode")
    remaining=$path
    prefix=
    while [[ $remaining == */* ]]; do
        prefix=$prefix${remaining%%/*}
        [[ -d $prefix && ! -L $prefix ]] || continue 2
        seed_attributes "$prefix"
        remaining=${remaining#*/}
        prefix=$prefix/
    done
    if [[ $old_mode == 160000 && -d $path && ! -L $path ]]; then
        mkdir -p -- "$scratch/$path"
    elif [[ $old_mode != 000000 && $old_mode != 160000 ]] && exists "$path"; then
        if [[ ! -f $path && ! -L $path ]]; then
            printf 'The worktree path %q changed before checkout.\n' "$path"
            exit 1
        fi
        cp -a -- "$path" "$journal/original-$i"
        if [[ $path == */* ]]; then mkdir -p -- "$scratch/${path%/*}"; fi
        rm -f -- "$scratch/$path"
        cp -a -- "$journal/original-$i" "$scratch/$path"
        originals[i]=1
    fi
done < "$journal/changes"

# Squash mode keeps the HEAD update in our prepared ref transaction while Git
# can still see the current branch for merge options and checkout filters.
check_operation
UNSTAGED_FILTER_ROOT="$root" shadow_git "${filter_config[@]}" \
    -c "$merge_options_key=$branch_options" -c core.fsmonitor=false -c core.splitIndex=false -c submodule.recurse=false \
    -c core.hooksPath="$journal/hooks" merge --ff-only --no-autostash --squash --no-commit \
    --strategy=ort --no-overwrite-ignore --no-stat -- "$target"
next_tree=$(shadow_git write-tree)
target_tree=$(git rev-parse --verify "$target^{tree}")
if [[ $next_tree != "$target_tree" ]]; then
    printf 'Git did not prepare the expected fast-forward tree.\n'
    exit 1
fi

declare -A skipped=()
if $sparse_enabled; then
    shadow_git ls-files -t -z > "$journal/prepared-paths"
    while IFS= read -r -d '' row; do
        if [[ $row == 'S '* ]]; then skipped["${row:2}"]=1; fi
    done < "$journal/prepared-paths"
fi

checkout_conflict() {
    printf 'The worktree path %q changed or would be overwritten. Review Changes and try again.\n' "$1"
    exit 1
}

make_live_parents() {
    local remaining=$1 directory=
    while [[ $remaining == */* ]]; do
        directory=$directory${remaining%%/*}
        if [[ ! -d $directory || -L $directory ]]; then
            mkdir -- "$directory" || checkout_conflict "$directory"
            created_dirs+=("$directory")
        fi
        remaining=${remaining#*/}
        directory=$directory/
    done
}

check_worktree
if ((${#paths[@]})); then
    install_device=$(stat -c '%d' -- "$root")
    if [[ $(stat -c '%d' -- "$journal") == "$install_device" ]]; then
        holding=$journal/install
        mkdir -- "$holding"
    else
        holding=$(mktemp -d -- "$root/.unstaged-install.XXXXXXXX")
    fi
    # Check exclusive file creation before moving anything out of the worktree.
    : > "$holding/link-test"
    if ! ln -PT -- "$holding/link-test" "$holding/link-check"; then
        printf 'The worktree filesystem could not prepare an exclusive checkout.\n'
        exit 1
    fi
    for i in "${!paths[@]}"; do
        path=${paths[i]}
        printf '%s %q\n' "$i" "$path" >> "$holding/paths"
        case ${new_modes[i]} in
            000000|160000) ;;
            *)
                [[ ! ${skipped["$path"]+present} ]] || continue
                if [[ ! -f $scratch/$path && ! -L $scratch/$path ]]; then
                    printf 'Git did not prepare the worktree file %q.\n' "$path"
                    exit 1
                fi
                cp -a -- "$scratch/$path" "$holding/incoming-$i"
                ;;
        esac
    done
fi

applying=true
for i in "${!originals[@]}"; do
    path=${paths[i]}
    same_device "$path" && same_file "$path" "$journal/original-$i" || checkout_conflict "$path"
    mv -T -- "$path" "$holding/original-$i"
    moved[i]=1
    # A save racing the check stays in the holding area and can be restored.
    same_file "$holding/original-$i" "$journal/original-$i" || checkout_conflict "$path"
done

for i in "${!moved[@]}"; do
    directory=${paths[i]}
    while [[ $directory == */* ]]; do
        directory=${directory%/*}
        if [[ -d $scratch/$directory && ! -L $scratch/$directory ]] || ! parents_are_directories "$directory" ||
            [[ -L $directory ]] || ! rmdir -- "$directory" 2>/dev/null; then
            break
        fi
        removed_dirs+=("$directory")
    done
done

for i in "${!paths[@]}"; do
    path=${paths[i]}
    if [[ ${new_modes[i]} == 160000 && -d $scratch/$path && ! -L $scratch/$path ]]; then
        make_live_parents "$path"
        if [[ ! -d $path || -L $path ]]; then
            mkdir -- "$path" || checkout_conflict "$path"
            created_dirs+=("$path")
        fi
    elif exists "$holding/incoming-$i"; then
        make_live_parents "$path"
        same_device "$path" || checkout_conflict "$path"
        if [[ -d $path && ! -L $path ]]; then
            rmdir -- "$path" || checkout_conflict "$path"
            removed_dirs+=("$path")
        fi
        # Exclusive publication preserves a save racing installation.
        ln -PT -- "$holding/incoming-$i" "$path" || checkout_conflict "$path"
        installed[i]=1
    fi
done

for i in "${!moved[@]}"; do
    same_file "$holding/original-$i" "$journal/original-$i" || checkout_conflict "${paths[i]}"
done
for i in "${!installed[@]}"; do
    path=${paths[i]}
    parents_are_directories "$path" && same_entry "$path" "$holding/incoming-$i" &&
        same_file "$path" "$scratch/$path" || checkout_conflict "$path"
done
check_operation
mv -f -- "$journal/next-index" "$index"
index_written=true
printf 'prepared\n' >&3

if ! IFS= read -r decision; then
    # The caller can lose its pipes after sending the commit. Wait for Git to
    # release the ref lock before deciding whether to keep the new checkout.
    decision=
    ref_lock=$common/$expected.lock
    for ((attempt=0; attempt<100; attempt++)); do
        [[ -e $ref_lock ]] || break
        sleep 0.05
    done
    if [[ -e $ref_lock ]]; then
        retain_journal=true
        printf 'The branch update could not be confirmed.\n'
        exit 1
    fi
fi
if [[ $decision == commit || $(git rev-parse --verify "$expected") == "$target" ]]; then
    committed=true
    printf 'committed\n' >&3
else
    printf 'aborted\n' >&3
fi
