if not set -q __halo
    set -g __halo 1
    # It shows Halo that a report is from here, and not something a program printed.
    set -g __halo_key ''
    test -n "$HALO_KEY"; and set -g __halo_key "halo=$HALO_KEY;"
    set -e HALO_KEY
    set -g __halo_styled 0
    set -g __halo_ran 0
    set -g __halo_shown 0
    function __halo_branch
        set -l at $PWD
        while not test -e "$at/.git"
            contains -- "$at" / '' .; and return
            set at (string replace -r '/[^/]*$' '' -- $at)
        end
        set -l git "$at/.git"
        if test -f "$git"
            read -l to <"$git"
            set to (string replace -r '^gitdir: ' '' -- $to)
            # Not to another computer.
            string match -qr '^[/\\\\][/\\\\?]' -- $to; and return
            string match -q '/*' -- $to; and set git $to; or set git "$at/$to"
        end
        test -r "$git/HEAD"; or return
        read -l head <"$git/HEAD"
        if string match -q 'ref: *' -- $head
            string replace -r '^ref: (refs/heads/)?' '' -- $head
        else
            string sub -l 7 -- $head
        end
    end
    function __halo_chosen
        # A folder with a drive is a relative one to fish on Windows.
        set -l file (string replace -r '^([A-Za-z]):' '/$1' -- "$HALO_PROMPT")
        test -n "$file"; and test -r "$file"; or return
        while read -l line
            printf '%s\n' $line
        end <"$file"
    end
    # The prompt that is chosen in Halo.
    function __halo_text
        set -l code $argv[1]
        test $__halo_shown = 1; or set code 0
        set -l all (__halo_chosen)
        test (count $all) -ge 5; or return
        set -l dir $PWD
        string match -q -- "$HOME/*" "$PWD/"; and set dir "~"(string sub -s (math (string length -- "$HOME") + 1) -- $PWD)
        set -l parts (string split / -- $dir)
        set -l name $parts[-1]
        test -n "$name"; or set name /
        test (count $parts) -gt 4; and set dir "…/"(string join / -- $parts[-3..-1])
        set -l git (__halo_branch)
        test (string length -- "$git") -gt 32; and set git (string sub -l 31 -- $git)…
        set -l i 2
        test -n "$git"; and set i 3
        test $code -ne 0; and set i (math $i + 2)
        set -l text (string replace -a \v \n -- $all[$i] | string collect)
        set -l from \x01 \x02 \x03 \x04
        set -l to "$dir" "$name" "$git" "$code"
        for n in 1 2 3 4
            set -l value (string replace -ra '[[:cntrl:]]' '' -- $to[$n] | string collect)
            set text (string replace -a -- $from[$n] "$value" $text | string collect)
        end
        printf '%s' $text
    end
    # Takes the place of the user's prompt while one is chosen, and puts it back.
    function __halo_dress
        set -l on 0
        test (count (__halo_chosen)) -ge 5; and set on 1
        test $on = $__halo_styled; and return
        set -g __halo_styled $on
        for f in fish_prompt fish_right_prompt
            if test $on = 1
                functions -e __halo_own_$f
                functions -q $f; and functions -c $f __halo_own_$f
                functions -e $f
            else
                functions -e $f
                functions -q __halo_own_$f; and functions -c __halo_own_$f $f
            end
        end
        if test $on = 1
            function fish_prompt
                __halo_text $status
            end
        end
    end
    function __halo_prompt --on-event fish_prompt
        # An empty line isn't a command, so what failed before it is shown once.
        set -g __halo_shown $__halo_ran
        set -g __halo_ran 0
        __halo_dress
        printf '\e]7;%sfile://%s\a\e]133;A;%s\a' "$__halo_key" (string escape --style=url -- $PWD) "$__halo_key"
    end
    function __halo_run --on-event fish_preexec
        set -g __halo_ran 1
        printf '\e]133;C;%scmdline_url=%s\a' "$__halo_key" (string escape --style=url -- (string sub -l 2000 -- $argv[1] | string collect))
    end
    function __halo_done --on-event fish_postexec
        printf '\e]133;D;%s%s\a' "$__halo_key" $status
    end
end
