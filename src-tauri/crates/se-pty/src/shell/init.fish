function __se_start --on-event fish_preexec
    builtin printf '\e]133;C\a'
end
function __se_done --on-event fish_postexec
    builtin printf '\e]133;D;%d\a' $status
end
function __se_prompt --on-event fish_prompt
    builtin printf '\e]133;A\a'
end
if functions -q fish_prompt
    functions -c fish_prompt __se_user_prompt
    function fish_prompt
        __se_user_prompt
        builtin printf '\e]133;B\a'
    end
end
