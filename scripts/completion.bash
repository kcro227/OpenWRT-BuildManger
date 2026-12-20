# Bash completion for owbm. Also works without the bash-completion package.
_owbm_completions() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]}
    local cmd=${COMP_WORDS[1]-} action=${COMP_WORDS[2]-}
    local words="" item
    COMPREPLY=()
    if (( COMP_CWORD == 1 )); then
        words="list select change sync status logs export backup import restore target package build custom run exec help --help --version"
    elif [[ $cmd == target && $COMP_CWORD == 2 ]]; then
        words="add remove init update config feed export import download clean distclean use save load list --help"
    elif [[ $cmd == package && $COMP_CWORD == 2 ]]; then
        words="feed install update --help"
    elif [[ $cmd == target && ( $action == use || $action == load ) ]]; then
        if [[ $cur == -* ]]; then
            words="--help"
            if [[ $action == use && " ${COMP_WORDS[*]} " != *" --save "* && " ${COMP_WORDS[*]} " != *" --force "* ]]; then
                words+=" --save --force"
            fi
        elif [[ -x ./owbm ]]; then
            local -a opts=(--plain)
            [[ $action == load ]] && opts+=(--archived)
            while IFS= read -r item; do
                [[ $item == "$cur"* ]] && COMPREPLY+=("$item")
            done < <(./owbm target list "${opts[@]}" 2>/dev/null)
            return 0
        fi
    elif [[ $cmd == target && $action == list ]]; then
        words="--archived --plain --help"
    elif [[ $cmd == status ]]; then
        case $prev in
            --format|-f) words="human shell json" ;;
            *) words="--format --help" ;;
        esac
    elif [[ $cmd == logs && $prev != --limit && $prev != -n ]]; then
        words="--limit --json --help"
    elif [[ $cmd == custom && $COMP_CWORD == 2 ]]; then
        local target file
        target=$(sed -n 's/^CONFIG_TARGET=//p' .config 2>/dev/null)
        [[ -n $target ]] || return 0
        for file in "targets/$target/custom/"*_*; do
            [[ -f $file ]] || continue
            item=${file##*/}
            item=${item#*_}
            item=${item%%.*}
            [[ $item == "$cur"* ]] && COMPREPLY+=("$item")
        done
        return 0
    elif [[ $cmd == export || $cmd == backup || $cmd == import || $cmd == restore ||
            ( $cmd == target && ( $action == export || $action == import ) ) ]]; then
        compopt -o filenames 2>/dev/null || true
        mapfile -t COMPREPLY < <(compgen -d -- "$cur")
        return 0
    fi
    mapfile -t COMPREPLY < <(compgen -W "$words" -- "$cur")
}
complete -F _owbm_completions owbm ./owbm
