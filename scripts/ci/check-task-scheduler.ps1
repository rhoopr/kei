# Register the Task Scheduler task from docs/background-sync.md exactly as
# the guide writes it, read it back, check it, and remove it again.
#
# The block is the fenced PowerShell after $Marker in the guide. Only the
# lines in $Replacements change: a stand-in program (whoami.exe) and config
# path for kei's, a throwaway task name, a first start a day ahead, and no
# Start-ScheduledTask, so Task Scheduler never runs the task. Each of those
# lines must appear in the block exactly once; when the guide changes one,
# update it here too. scripts/ci/test_task_scheduler.py pins the marker and
# these lines on Linux. Runs in Windows PowerShell 5.1 and PowerShell 7.

param(
    [string]$Guide = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'docs\background-sync.md')
)

$ErrorActionPreference = 'Stop'

$Marker = '<!-- ci: scripts/ci/check-task-scheduler.ps1 registers this block -->'
$CheckTask = 'kei-guide-check-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
$CheckExe = Join-Path $env:SystemRoot 'System32\whoami.exe'
# A space in the path checks the guide's quoting of --config.
$CheckConfig = Join-Path $env:TEMP 'kei guide check\config.toml'
$CheckStart = (Get-Date).AddDays(1)

# Guide line => what runs instead. Applied in order.
$Replacements = [ordered]@{
    'Start-ScheduledTask -TaskName "kei"' = ''
    '$kei = (Get-Command kei).Source' = '$kei = $CheckExe'
    '$config = "$env:USERPROFILE\.config\kei\config.toml"' = '$config = $CheckConfig'
    '-At (Get-Date)' = '-At $CheckStart'
    '-TaskName "kei"' = '-TaskName $CheckTask'
}

function Get-GuideBlock([string]$Path) {
    $lines = (Get-Content -LiteralPath $Path -Encoding UTF8 -Raw) -split "\r?\n"
    $at = [array]::IndexOf($lines, $Marker)
    if ($at -lt 0 -or [array]::LastIndexOf($lines, $Marker) -ne $at) {
        throw "$Path must have the marker line exactly once: $Marker"
    }
    if ($lines[$at + 1] -ne '```powershell') {
        throw "$Path`: the line after the marker must open a powershell fence"
    }
    $end = $at + 2
    while ($end -lt $lines.Count -and $lines[$end] -ne '```') { $end++ }
    if ($end -ge $lines.Count) { throw "$Path`: the powershell fence after the marker is not closed" }
    return ($lines[($at + 2)..($end - 1)] -join "`n")
}

function Count-Text([string]$Text, [string]$Needle) {
    return ([regex]::Matches($Text, [regex]::Escape($Needle))).Count
}

$block = Get-GuideBlock $Guide
foreach ($line in $Replacements.Keys) {
    $count = Count-Text $block $line
    if ($count -ne 1) {
        throw "The guide's Task Scheduler block has '$line' $count times, not once; update $PSCommandPath"
    }
    $block = $block.Replace($line, $Replacements[$line])
}
if ((Count-Text $block 'Start-ScheduledTask') -ne 0 -or (Count-Text $block '"kei"') -ne 0) {
    throw "The guide's Task Scheduler block starts or names the real task in a way this check does not replace:`n$block"
}
Write-Host "Running the guide's block as task $CheckTask`:"
Write-Host $block

$failures = [System.Collections.Generic.List[string]]::new()
function Expect([bool]$Ok, [string]$What) {
    if ($Ok) { Write-Host "ok: $What" } else { Write-Host "FAILED: $What"; $failures.Add($What) }
}
function Is-CurrentUser([string]$UserId) {
    return $UserId -eq $env:USERNAME -or $UserId -eq "$env:USERDOMAIN\$env:USERNAME"
}

try {
    $null = . ([scriptblock]::Create($block))
    $task = Get-ScheduledTask -TaskName $CheckTask
    $info = Get-ScheduledTaskInfo -TaskName $CheckTask
    Write-Host "Current user: $env:USERNAME or $env:USERDOMAIN\$env:USERNAME"
    $task.Triggers | Format-List * | Out-String | Write-Host
    $task.Triggers | ForEach-Object { $_.Repetition } | Format-List Interval, Duration | Out-String | Write-Host
    $task.Settings | Format-List MultipleInstances, ExecutionTimeLimit, StartWhenAvailable,
        DisallowStartIfOnBatteries, StopIfGoingOnBatteries | Out-String | Write-Host

    Expect ($task.Description -eq 'kei background sync') "description is 'kei background sync' ($($task.Description))"
    Expect (Is-CurrentUser $task.Principal.UserId) "runs as the current user ($($task.Principal.UserId))"
    Expect ("$($task.Principal.LogonType)" -eq 'Interactive') "runs only while the user is logged on ($($task.Principal.LogonType))"

    $actions = @($task.Actions)
    Expect ($actions.Count -eq 1) "one action ($($actions.Count))"
    Expect ($actions[0].Execute -eq $CheckExe) "the action runs the program from `$kei ($($actions[0].Execute))"
    $arguments = "service run --config `"$CheckConfig`""
    Expect ($actions[0].Arguments -eq $arguments) "the action's arguments are $arguments ($($actions[0].Arguments))"

    $triggers = @($task.Triggers)
    Expect ($triggers.Count -eq 2) "two triggers ($($triggers.Count))"
    $logon = @($triggers | Where-Object { $_.CimClass.CimClassName -eq 'MSFT_TaskLogonTrigger' })
    $repeat = @($triggers | Where-Object { $_.CimClass.CimClassName -eq 'MSFT_TaskTimeTrigger' })
    Expect ($logon.Count -eq 1) 'one logon trigger'
    if ($logon.Count -eq 1) {
        Expect (Is-CurrentUser $logon[0].UserId) "the logon trigger is for the current user ($($logon[0].UserId))"
        Expect ($logon[0].Enabled) 'the logon trigger is enabled'
    }
    Expect ($repeat.Count -eq 1) 'one time trigger'
    if ($repeat.Count -eq 1) {
        Expect ($repeat[0].Enabled) 'the time trigger is enabled'
        Expect ($repeat[0].Repetition.Interval -eq 'PT5M') "the time trigger repeats every 5 minutes ($($repeat[0].Repetition.Interval))"
        Expect ([string]::IsNullOrEmpty($repeat[0].Repetition.Duration)) "the repetition has no end ('$($repeat[0].Repetition.Duration)')"
        Expect ([datetime]$repeat[0].StartBoundary -gt (Get-Date)) "the first start is in the future ($($repeat[0].StartBoundary))"
    }

    $settings = $task.Settings
    Expect ("$($settings.MultipleInstances)" -eq 'IgnoreNew') "if the task is already running, no new instance starts ($($settings.MultipleInstances))"
    Expect ($settings.ExecutionTimeLimit -eq 'PT0S') "no execution time limit ($($settings.ExecutionTimeLimit))"
    Expect ($settings.StartWhenAvailable) 'a missed start runs as soon as possible'
    Expect (-not $settings.DisallowStartIfOnBatteries) 'starts on batteries'
    Expect (-not $settings.StopIfGoingOnBatteries) 'does not stop on batteries'

    # 267011 is SCHED_S_TASK_HAS_NOT_RUN.
    Expect ("$($task.State)" -ne 'Running' -and $info.LastTaskResult -eq 267011) "the task never ran (state $($task.State), last result $($info.LastTaskResult))"
} catch {
    $failures.Add("the guide's block failed: $_")
    Write-Host "FAILED: $_"
} finally {
    Unregister-ScheduledTask -TaskName $CheckTask -Confirm:$false -ErrorAction SilentlyContinue
}

if (Get-ScheduledTask -TaskName $CheckTask -ErrorAction SilentlyContinue) {
    $failures.Add("task $CheckTask is still registered")
}
if ($failures.Count -gt 0) {
    Write-Host "$($failures.Count) check(s) failed:"
    $failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "The Task Scheduler block in $Guide registers the documented task; $CheckTask was removed."
