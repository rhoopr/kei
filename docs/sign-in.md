# Sign in to iCloud

kei signs in to iCloud with your Apple ID and password, the same way iCloud.com does. Apple then asks for a six-digit two-factor code from one of your Apple devices. kei saves the session, so later runs usually need neither the password nor a code.

This page covers what your Apple ID needs, signing in, two-factor codes on a server or in Docker, and where kei gets your password.

## Account requirements

kei can back up an Apple ID that has:

- **Advanced Data Protection (ADP) turned off.** ADP blocks the iCloud web access kei uses. Turning it off removes end-to-end encryption for Photos and the other data ADP protects, and Apple then holds the keys. Read [Apple's explanation](https://support.apple.com/en-us/108756) before you decide. If you want to keep ADP on, kei cannot back up this library.
- **iCloud data access on the web turned on.** This is needed as well as ADP being off. Web access alone is not enough.
- **iCloud Photos turned on.**
- **Two-factor codes sent to a trusted Apple device.** kei asks Apple to send the code to your iPhone, iPad or Mac. Codes by text message only (SMS) are not supported.
- **No hardware security keys.** Apple IDs with FIDO security keys (such as a YubiKey) registered are not supported. kei stops with an error at sign-in ([#221](https://github.com/rhoopr/kei/issues/221) has the original report).

Sign in with your Apple ID password. App-specific passwords don't work.

### Turn off ADP and turn on web access

The names of these settings vary with the OS version.

| Setting | iPhone or iPad | Mac |
|---|---|---|
| Turn off ADP | Settings > [your name] > iCloud > Advanced Data Protection > **Turn Off** | System Settings > [your name] > iCloud > Advanced Data Protection > **Turn Off** |
| Web access, iOS / macOS 26.4 and later | Settings > [your name] > iCloud > iCloud.com > **Allow Data Access** | System Settings > [your name] > iCloud > Data Access on iCloud.com > **Allow Data Access** |
| Web access, earlier versions | Settings > [your name] > iCloud > **Access iCloud Data on the Web** | System Settings > [your name] > iCloud > **Access iCloud Data on the Web** |

Apple describes web access in [Manage access to your iCloud data on the web](https://support.apple.com/en-us/102630).

If ADP is on, kei stops after signing in with `Advanced Data Protection (ADP) is enabled on this account`, or with `iCloud Photos is not available through Apple's web API`, followed by these steps. The second message can also mean iCloud Photos setup isn't finished: sign in at [icloud.com](https://www.icloud.com/) and open Photos once.

If security keys are registered, kei stops with `This Apple ID has FIDO/WebAuthn hardware security keys registered`. kei cannot sign in to that account. Removing the keys (Settings > [your name] > Sign-In & Security > Security Keys) lowers your account's protection, so treat that as a decision about your account, not a troubleshooting step.

## Sign in for the first time

Set your Apple ID as `[auth].username` in the config file (`kei config setup` does this), then run:

```sh
kei login
```

Add `--config /path/to/config.toml` if your config is not in the default place. Use the same config, data directory and user account that your backup will run with.

kei asks for your password unless it already has one from a [password source](#passwords). Then Apple sends a code to your trusted devices, and kei asks for it:

```text
Enter 2FA code (or press Enter to request a new code):
```

Type the six digits. Spaces and dashes are ignored. Press Enter without a code to ask Apple for a new one. After three wrong codes, kei stops; run `kei login` again for a new code. kei prints `Signed in to iCloud.` when it is done.

`kei login` doesn't download anything. `kei sync` and `kei service run` also sign in when they need to, so `kei login` is optional on a computer where you run `kei sync` in a terminal. Use it before you start a background service or a container.

`ICLOUD_USERNAME` sets the Apple ID for one run instead of `[auth].username`.

## The saved session

After you sign in, kei saves the session in its data directory: `data_dir` in the config, `KEI_DATA_DIR`, or `cookies/` under the kei folder (`/config` in Docker). The files are readable only by their owner. Treat the data directory as private: the saved session gives access to your iCloud account.

Each run first tries the saved session. If iCloud no longer accepts it, kei signs in again with your password. This usually doesn't need a new code.

Apple decides how long a saved session lasts and can end it at any time. kei cannot extend it. When Apple asks for a new two-factor code:

- **In a terminal**, kei asks for the code, as on the first sign-in.
- **`kei sync` and `kei login` without a terminal** stop with exit code 3 and the message `iCloud needs a two-factor code to sign in.` Get a code as described in [Two-factor codes without a terminal](#two-factor-codes-without-a-terminal), then run the command again.
- **`kei service run`, and `kei sync` with `[watch].interval` set,** log the steps to follow and wait for the code. Send the code with `kei login submit-code`, and the sync continues. kei waits until a code arrives or you stop it, and repeats the steps in the log every hour. While it waits, `health.json` and `/healthz` report it as a problem; see [Health](monitoring.md#health).

`kei sync` and `kei service run` also run your [notification script](monitoring.md#notification-scripts) with `KEI_EVENT=2fa_required`. Use it to get an alert on your phone or by email when a code is needed. If signing in again fails for another reason during a sync, the script gets `KEI_EVENT=session_expired`.

## Two-factor codes without a terminal

On a server, in Docker or when kei runs in the background, use two commands:

```sh
kei login get-code
kei login submit-code 123456
```

1. `kei login get-code` asks Apple to send a code to your trusted devices. It signs in with your password first if it has to, so kei needs a [password source](#passwords) that works without a prompt, such as a saved password.
2. `kei login submit-code` sends the code you received. Replace `123456` with it.

A code on the command line is visible to other programs on the computer while `submit-code` runs, for example in `ps`. To keep it out of the process list, send it on standard input or in `KEI_TWO_FACTOR_CODE`:

```sh
echo 123456 | kei login submit-code
KEI_TWO_FACTOR_CODE=123456 kei login submit-code
```

If `KEI_TWO_FACTOR_CODE` is set, kei uses it and does not read standard input. Pass `-` to read standard input anyway.

Run both as the same user, with the same `--config` and `KEI_DATA_DIR`, as the kei process that needs the code. A waiting service notices the new session and continues. A command that already stopped, such as `kei sync`, needs to be run again.

Each `get-code` asks for a new code, so send the newest one. If kei already has a working session, `get-code` stops with `kei is already signed in to iCloud; no two-factor code is needed.` and `submit-code` prints `Already signed in to iCloud. No two-factor code was needed.`

If another kei process is signing in at that moment, these commands wait a few seconds and try again.

For Docker, run them with `docker compose exec` and the right user; see [Docker: two-factor codes](docker.md#two-factor-codes).

## When signing in keeps failing

kei stops instead of retrying when retrying can't help, because each password sign-in counts toward Apple's limits.

| What kei says | What to do |
|---|---|
| Apple error `-20101` | Apple rejected the password. Save the right one with `kei password set` (or update your password file or command), then run kei again or restart the service. kei exits with code 4. |
| Apple error `-20209` | Apple locked the account. Unlock it at [iforgot.apple.com](https://iforgot.apple.com), save the new password, then restart kei. kei exits with code 4. |
| Apple error `-20283` | Apple did not accept the sign-in, for example because the Apple ID does not exist. Check `[auth].username` and `ICLOUD_USERNAME`, save the right password with `kei password set` (or update your password file or command), then run kei again. kei exits with code 3. |
| HTTP 429, or an HTTP 5xx code such as `HTTP 503` | Apple's sign-in service is busy. Wait a while, then run kei again. kei exits with code 6. |
| `Two-factor sign-in did not finish` | Run `kei login` (or `get-code` and `submit-code`) again and use the newest code. |
| `This Apple ID uses ...` and a `[auth].domain` value | Set that value; see [Accounts in mainland China](#accounts-in-mainland-china). |
| `iCloud signed in to a different Apple ID than expected` | Check `[auth].username` and `ICLOUD_USERNAME`, then run kei again. kei changed nothing. |

If codes keep failing or Apple keeps rejecting the saved session, start the session over:

```sh
kei reset session
```

This deletes the saved session only. Your saved password, the backup state and your photos are kept. The next sign-in needs your password and a new two-factor code. Without a terminal, add `--yes`. Stop the service first: `reset session` can't run while another kei command uses the account. Don't delete the state database to fix a sign-in problem.

## Accounts in mainland China

Apple IDs in mainland China use iCloud at `icloud.com.cn`. Set this in the config:

```toml
[auth]
username = "you@example.com"
domain = "cn"
```

The default is `"com"`. If the setting is wrong, kei stops and names the value to set.

kei keeps saved sessions and saved passwords separately for each Apple ID and domain. After changing `[auth].domain`, run `kei password set` and `kei login` again.

## Passwords

kei needs your Apple ID password to sign in when there is no working saved session. It can read it from a saved password, a file or a password manager, or ask for it in a terminal.

### Choose a password source

| Where kei runs | Use |
|---|---|
| Your own computer | `kei password set`, which saves it in the system keyring |
| Docker or a NAS on a host only you control | `kei password set`, which saves it in an encrypted file under `/config` |
| Docker with secrets, or a shared host | A Docker secret with `[auth].password_file`, or a password manager with `[auth].password_command` |
| A Linux server, or systemd without a desktop session | `[auth].password_file` or `[auth].password_command`; the keyring there is often locked or missing |
| Windows Task Scheduler without a saved Windows password | `[auth].password_file`; see [Background sync](background-sync.md#windows) |

`kei config setup` offers the same choices.

### Save the password with kei password

```sh
kei password set
```

kei asks for the password and saves it. It doesn't check the password with Apple; the next sign-in uses it. To save it without a terminal, read it from a file or a command:

```sh
kei password --password-file /run/secrets/icloud_password set
kei password --password-command "op read 'op://vault/icloud/password'" set
```

`kei password backend` prints where the saved password is: `keyring`, `encrypted-file` or `none`. `kei password clear` removes it from both places.

Run these as the same user, with the same config and data directory, as the kei process that signs in. A service running as another user can't see your keyring or your data directory.

### Where kei keeps a saved password

kei first tries the system keyring:

- macOS: Keychain
- Windows: Credential Manager
- Linux and FreeBSD: the Secret Service, such as GNOME Keyring or KWallet

If the keyring is missing, locked or not reachable, as in Docker, on most servers and over SSH, kei logs `The system keyring is unavailable; saving the password to an encrypted file in kei's data folder instead` and saves it there. The encryption key is stored in the same data directory. This keeps the password out of plain sight, in `grep` results, file listings and `docker inspect`, but anyone who can read the data directory can decrypt it. Protect the data directory, or use a password file or password command if that isn't enough.

### Password file

Put the password alone in a file and point kei at it:

```toml
[auth]
password_file = "/run/secrets/icloud_password"
```

kei reads the file each time it signs in, so you can change the password in the file without restarting kei. A trailing newline is ignored. kei warns `Password file can be read by other users` when the file is readable by others, and suggests `chmod 600`. Files under `/run/secrets/` are exempt, because Docker and Kubernetes publish secrets that way.

`--password-file` and `KEI_PASSWORD_FILE` set the same thing for one run.

### Password command

kei runs the command each time it signs in and uses what it prints:

```toml
[auth]
password_command = "op read 'op://vault/icloud/password'"
```

This works with password managers such as 1Password, Bitwarden, Vault or `pass`. The command runs with `sh -c`, must exit with status 0 and must print the password. A trailing newline is ignored. kei stops the command after 30 seconds. Error messages show the exit status, not the command.

Password commands don't work on Windows, because Windows has no `sh`. Use a password file there, or run kei under WSL. In Docker, the command must exist inside the container.

`--password-command` and `KEI_PASSWORD_COMMAND` set the same thing for one run.

### Which source kei uses

Set either a password file or a password command, not both. kei refuses both in the config file, and both on the command line or in the environment.

When several sources are set, kei uses the first one in this list:

1. `--password-command` or `--password-file`, or `KEI_PASSWORD_COMMAND` or `KEI_PASSWORD_FILE`
2. `ICLOUD_PASSWORD` (not recommended)
3. `[auth].password_command` or `[auth].password_file`
4. The password saved with `kei password set`
5. A prompt, only in a terminal

`--password`, also not recommended, comes before all of them. It can't be combined with a password file or command. `--password`, or a source from step 1 or 2, makes kei ignore the config file's password file and password command for that run.

Without a terminal and without any of these, kei stops with `No iCloud password is configured, and kei cannot prompt because stdin is not a terminal.` and lists the options.

### Not recommended: --password and ICLOUD_PASSWORD

kei still accepts the password as `--password` (`-p`) or in the `ICLOUD_PASSWORD` environment variable, but they expose it. A password on the command line shows in process listings and your shell history. An environment variable shows in `docker inspect` and in the environment of the shell or service that sets it. Use a saved password, a password file or a password command instead.

`kei sync --save-password` saves a `--password` value after signing in. Use `kei password set` instead.

A password in the config file, `[auth].password`, is not accepted. kei stops and suggests the alternatives.

kei never writes your password to logs or reports.
