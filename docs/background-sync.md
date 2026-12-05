# Run kei in the background

`kei service run` is kei's long-running worker. It syncs, waits for `[watch].interval` (once a day when no interval is set), and syncs again until it is told to stop. kei does not install, start or monitor itself. A supervisor does that: systemd on Linux, launchd on macOS, Task Scheduler on Windows, or Docker.

v0.30.0 removed `kei install`, `kei uninstall` and `kei service status`. A service an earlier `kei install` set up on Linux or macOS keeps working, because it only runs `kei service run --config …`. On Windows it stops starting; see [Windows](#windows). To remove an old service, see [Remove a service an earlier kei install set up](#remove-a-service-an-earlier-kei-install-set-up).

Finish a first sync in a terminal before you set up background sync: run `kei config setup`, then `kei sync`, and check the result. Then the background service starts from a config, a saved login and a backup state you have already checked.

## Who does what

| Job | kei | Supervisor |
|---|---|---|
| Start at boot or login | | systemd, launchd, Task Scheduler, Docker |
| Stop | On the first SIGTERM or Ctrl-C, stops the downloads in progress, keeps their partial files for the next run and exits, within 30 seconds. A second signal exits at once. | Sends the stop signal and waits. A kill without a signal (Task Scheduler's "End", `kill -9`) skips the clean stop; kei picks up the owed work on its next run. |
| Restart after a crash | | `Restart=on-failure`, `KeepAlive`, a repeating Task Scheduler trigger, `restart: unless-stopped` |
| When to sync | `[watch].interval`; `service run` falls back to once a day | Keeps the process running |
| Logs | Writes to stderr | journald, launchd's log files, Docker logs. Task Scheduler keeps none. |
| Status | `kei status` shows the backup. `health.json` in the data directory and `/healthz` on the HTTP port (`[server].port`, 9090 by default) show the last cycle. | `systemctl --user status kei`, `launchctl print`, Task Scheduler, `docker compose ps` |
| Config, saved login and state | Reads them from the paths below | Runs kei as the user who owns them |
| Upgrades | | Replace the binary or image, then restart the service |

kei locks each account's session while it runs, so two kei processes never sync the same account at once. A background service lets go of the lock while it waits between cycles, so a `kei sync` you start then usually runs, and the service stops with exit code 3 when it wakes and finds the lock taken. `kei login` and `kei list` wait about 15 seconds for the lock; other commands stop at once. Run one background service per account, and stop it before running `kei sync` or other commands that change state against the same data.

## Paths and credentials

kei keeps its config and state in `~/.config/kei` (`$XDG_CONFIG_HOME/kei` when `XDG_CONFIG_HOME` is an absolute path; `%USERPROFILE%\.config\kei` on Windows). State is in `cookies/` there, unless `data_dir` or `KEI_DATA_DIR` says otherwise. Pass the config with an absolute `--config` path, so the service doesn't depend on the supervisor's working directory or environment. If you use `KEI_DATA_DIR`, set it in the service too.

The password is stored in the operating system's keyring (macOS Keychain, Windows Credential Manager, Secret Service on Linux) or in an encrypted file in the kei folder. `kei password backend` shows which. The service must run as the user who ran `kei login` and `kei password set`, so it finds the same keyring and folder. On a headless Linux machine the Secret Service keyring is often locked or missing; check `kei password backend`, or use `[auth].password_file` or `[auth].password_command`.

Apple may ask for a new two-factor code while the service runs. Request and submit it from a terminal as the same user, with the same `--config`: `kei login get-code`, then `kei login submit-code 123456`. The waiting service continues with the new session.

Use the path of the `kei` binary that stays the same across upgrades. With Homebrew that is `/opt/homebrew/bin/kei` (Apple silicon), `/usr/local/bin/kei` (Intel Mac) or `/home/linuxbrew/.linuxbrew/bin/kei` (Linux), not the versioned path under `Cellar`, which `brew cleanup` deletes. `command -v kei` shows the path in your shell.

## Linux: systemd user service

Save this as `~/.config/systemd/user/kei.service`. Change `ExecStart` to your binary's path. `%h` is your home directory.

```ini
[Unit]
Description=kei Media Sync Engine
Documentation=https://github.com/rhoopr/kei/blob/main/docs/background-sync.md
After=network-online.target
Wants=network-online.target

[Service]
Type=notify
Environment=MALLOC_ARENA_MAX=2
ExecStart=/usr/local/bin/kei service run --config %h/.config/kei/config.toml
Restart=on-failure
RestartSec=10s
WatchdogSec=120
NotifyAccess=main

[Install]
WantedBy=default.target
```

kei tells systemd when it is ready and pings the watchdog while it runs, so `Type=notify` and `WatchdogSec` work as written. kei detects systemd on its own; don't set `[watch].notify_systemd = false` with this unit, or systemd stops kei for never reporting ready. `MALLOC_ARENA_MAX=2` keeps memory use down during long runs.

Start it, and let it run while you are logged out:

```sh
systemctl --user daemon-reload
systemctl --user enable --now kei
sudo loginctl enable-linger "$USER"
```

Without linger, the service stops when you log out. Check it and read its log with:

```sh
systemctl --user status kei
journalctl --user -u kei -f
```

### System-wide unit

To run kei from `/etc/systemd/system/kei.service` instead, use the same unit with a `User=` line, an absolute config path and the system target. Run the `systemctl` commands with `sudo` and without `--user`, and read the log with `journalctl -u kei`.

```ini
[Unit]
Description=kei Media Sync Engine
Documentation=https://github.com/rhoopr/kei/blob/main/docs/background-sync.md
After=network-online.target
Wants=network-online.target

[Service]
Type=notify
User=alice
Environment=MALLOC_ARENA_MAX=2
ExecStart=/usr/local/bin/kei service run --config /home/alice/.config/kei/config.toml
Restart=on-failure
RestartSec=10s
WatchdogSec=120
NotifyAccess=main

[Install]
WantedBy=multi-user.target
```

Replace `alice` with the user who owns the kei folder.

## macOS: launchd LaunchAgent

Save this as `~/Library/LaunchAgents/com.rhoopr.kei.plist`. Replace `alice` with your user name; launchd doesn't expand `~`. Use `/usr/local/bin/kei` on an Intel Mac.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>com.rhoopr.kei</string>
	<key>ProgramArguments</key>
	<array>
		<string>/opt/homebrew/bin/kei</string>
		<string>service</string>
		<string>run</string>
		<string>--config</string>
		<string>/Users/alice/.config/kei/config.toml</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>10</integer>
	<key>ExitTimeOut</key>
	<integer>30</integer>
	<key>StandardOutPath</key>
	<string>/Users/alice/Library/Logs/kei/stdout.log</string>
	<key>StandardErrorPath</key>
	<string>/Users/alice/Library/Logs/kei/stderr.log</string>
	<key>WorkingDirectory</key>
	<string>/Users/alice</string>
	<key>ProcessType</key>
	<string>Background</string>
</dict>
</plist>
```

`KeepAlive` with `SuccessfulExit` set to false restarts kei when it exits with an error, at most every 10 seconds (`ThrottleInterval`). `ExitTimeOut` gives kei 30 seconds to finish its downloads after a stop before launchd kills it. A LaunchAgent runs while you are logged in and can read your login keychain.

Create the log folder, check the file and load it:

```sh
mkdir -p ~/Library/Logs/kei
plutil -lint ~/Library/LaunchAgents/com.rhoopr.kei.plist
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.rhoopr.kei.plist
launchctl print "gui/$(id -u)/com.rhoopr.kei"
tail -f ~/Library/Logs/kei/stderr.log
```

kei's log goes to `stderr.log`.

## Windows

Windows runs kei as a scheduled task. Task Scheduler starts `kei service run` when you log on, and a second trigger tries again every 5 minutes. While kei is running, those tries do nothing; after a crash, the next one starts it again.

In PowerShell, as the user who ran `kei login`:

<!-- ci: scripts/ci/check-task-scheduler.ps1 registers this block -->
```powershell
$kei = (Get-Command kei).Source
$config = "$env:USERPROFILE\.config\kei\config.toml"
$action = New-ScheduledTaskAction -Execute $kei -Argument "service run --config `"$config`""
$atLogOn = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$every5Minutes = New-ScheduledTaskTrigger -Once -At (Get-Date) `
    -RepetitionInterval (New-TimeSpan -Minutes 5)
$settings = New-ScheduledTaskSettingsSet `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -MultipleInstances IgnoreNew -StartWhenAvailable `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName "kei" -Description "kei background sync" `
    -Action $action -Trigger $atLogOn, $every5Minutes -Settings $settings
Start-ScheduledTask -TaskName "kei"
```

`-ExecutionTimeLimit ([TimeSpan]::Zero)` matters: by default Task Scheduler stops a task after 72 hours. `-MultipleInstances IgnoreNew` is "If the task is already running: Do not start a new instance", so the 5-minute trigger never starts a second kei. Open the task's Triggers tab and check that the repeating trigger says "Repeat task every 5 minutes" with a duration of "Indefinitely"; set it there if your Windows version shows an end. Task Scheduler's own restart-on-failure settings are not used here: they are reported to apply only when a task fails to launch, not when the program exits with an error. If kei crashes, the next 5-minute trigger, your next logon, or `Start-ScheduledTask -TaskName kei` brings it back.

kei's Windows CI runs these commands as written, in Windows PowerShell and PowerShell 7, with a stand-in program and task name and a first start a day ahead. It registers the task as the CI user, reads it back, and checks the two triggers, the 5-minute repetition with no end, "Do not start a new instance", the time limit, the battery settings and the `service run --config` arguments; then it removes the task without starting it. The script is [`scripts/ci/check-task-scheduler.ps1`](../scripts/ci/check-task-scheduler.ps1).

To start kei at boot, before anyone logs on, use `New-ScheduledTaskTrigger -AtStartup` in place of the logon trigger, keep the 5-minute trigger, and add `-User "$env:USERDOMAIN\$env:USERNAME" -Password <your Windows password>` to `Register-ScheduledTask`, so the task runs as you whether or not you are logged on. Task Scheduler stores that password, as the old Windows service did. A task registered without a stored password may not be able to read Credential Manager; use `[auth].password_file` for it.

Stopping the task, with "End" in Task Scheduler or `Stop-ScheduledTask`, ends kei at once, without the clean stop that Ctrl-C gives. Logging off does the same to a task that runs only while you are logged on. kei's state is saved as it goes, so the next run picks up the downloads that were owed; a download that was interrupted starts again. Check the task with `Get-ScheduledTaskInfo -TaskName kei`. Task Scheduler doesn't keep kei's output; run `kei status` to see the backup.

## Docker Compose

The image's default command is `kei service run --config /config/config.toml`. Add `restart: unless-stopped` and `stop_grace_period: 30s` to the service, start it with `docker compose up -d`, and read the log with `docker compose logs -f kei`. Follow [First backup with Docker](docker-first-backup.md) for the whole setup, including two-factor codes. The container's healthcheck uses `/healthz`.

To upgrade, pin a release tag in `compose.yaml`, then run `docker compose pull` and `docker compose up -d`.

## Synology Container Manager

In Container Manager, create a project from the same `compose.yaml`: the `kei` service with a persistent `/config` folder, a `/photos` folder, `PUID` and `PGID` set to the owner of those folders, `restart: unless-stopped` and `stop_grace_period: 30s`. Run `kei password set` and `kei login` with `docker compose run` over SSH, as in [Sign in](docker-first-backup.md#sign-in), before you start the project. See [Docker: Synology](docker.md#synology).

## Upgrading

Stop the service, replace the binary (or `brew upgrade kei`), read the [upgrade checklist](upgrade.md), then start the service again:

| Supervisor | Stop | Start |
|---|---|---|
| systemd user service | `systemctl --user stop kei` | `systemctl --user start kei` |
| launchd | `launchctl bootout "gui/$(id -u)/com.rhoopr.kei"` | `launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.rhoopr.kei.plist` |
| Task Scheduler | `Stop-ScheduledTask -TaskName kei` | `Start-ScheduledTask -TaskName kei` |
| Docker Compose | `docker compose stop kei` | `docker compose up -d` |

## Remove a service an earlier kei install set up

These steps undo what `kei install` did on each platform. They don't touch your photos, config or backup state. To also remove what `kei uninstall --purge` removed, see [Remove kei's files](#remove-keis-files).

### Linux

`kei install` wrote `~/.config/systemd/user/kei.service` (under `$XDG_CONFIG_HOME` when it is set), or `/etc/systemd/system/kei.service` with `--system`.

```sh
systemctl --user disable --now kei
rm ~/.config/systemd/user/kei.service
systemctl --user daemon-reload
```

For the system-wide unit: `sudo systemctl disable --now kei`, `sudo rm /etc/systemd/system/kei.service`, `sudo systemctl daemon-reload`.

`kei install` also turned on linger for your user. If the unit file has the line `# X-Kei-Previous-Linger=disabled`, linger was off before, and `kei uninstall` would have turned it off again. Do that yourself with `sudo loginctl disable-linger "$USER"`, unless another user service needs it. Read the line before deleting the file.

### macOS

`kei install` wrote `~/Library/LaunchAgents/com.rhoopr.kei.plist` and logged to `~/Library/Logs/kei`.

```sh
launchctl bootout "gui/$(id -u)/com.rhoopr.kei"
rm ~/Library/LaunchAgents/com.rhoopr.kei.plist
```

If `bootout` reports that the domain is unavailable (for example over SSH), use `launchctl unload ~/Library/LaunchAgents/com.rhoopr.kei.plist`.

### Windows

`kei install` registered a Windows service named `com.rhoopr.kei` ("kei Media Sync Engine"). From v0.30.0 that service fails to start, with error 1053, because kei no longer answers the Service Control Manager. Remove it from an elevated PowerShell, then set up the [scheduled task](#windows). Type `sc.exe`: in PowerShell, `sc` means `Set-Content`.

```powershell
sc.exe stop com.rhoopr.kei
sc.exe delete com.rhoopr.kei
```

### Homebrew paths in services kei installed

`kei install` recorded the full path of the running binary. With Homebrew that is the versioned path under `Cellar`, which `brew cleanup` deletes after an upgrade. If an old unit or plist names a `Cellar` path, change it to the stable path above, or replace the file with the example in this guide.

## Remove kei's files

`kei uninstall --purge` removed the stored password and the kei folder. To do the same by hand, first stop and remove the service, then, as the same user and with the same config:

```sh
kei password clear
```

Then delete the kei folder: `~/.config/kei` (or `$XDG_CONFIG_HOME/kei`; `%USERPROFILE%\.config\kei` on Windows). On macOS, also delete `~/Library/Logs/kei`. The kei folder holds your config, saved login and backup state, so keep a copy if you might use kei again. `--purge` refused when the config or state lived elsewhere; check `data_dir`, `KEI_DATA_DIR` and `--config` before deleting anything. Your photos are wherever `[download].directory` points, and neither `--purge` nor these steps delete them.
