# Digit: security model

Digit runs as you, never as root. Whenever something needs more rights, a system
service or polkit asks for your password, and Digit itself never sees it. The one
exception is the lock screen, which has to check your password; it does that in a
separate process (see below).

## Settings

`digit-settings` changes the system, so it follows these rules without exception.

1. **Never root.** The app always runs as the logged-in user. It has no setuid bit, no `sudo`/`pkexec` wrapper and no helper daemon of its own.
2. **Privileged work goes through audited system services.** Packages are installed, removed and updated by PackageKit; firmware is read from fwupd. Both are D-Bus services that ask polkit for every privileged action, so authentication happens in the session's polkit agent and the app never sees a password.
3. **Trusted packages only.** Installs and driver switches set PackageKit's `only-trusted` flag: unsigned packages or untrusted repositories fail instead of installing.
4. **Preview before change.** Every removal, update and driver switch runs as a simulation first and shows the complete list of affected packages. Nothing changes until that list is confirmed.
5. **Protected core.** Removal is refused when the app or anything it would take with it belongs to the protected set (kernel, glibc, systemd, polkit, PackageKit, zypper/rpm, Mesa, NVIDIA driver packages, PipeWire, niri and others; see `crates/kit/src/guard.rs`). Removals that would pull in more than 40 packages are stopped too.
6. **No shells, no string commands.** External programs (`flatpak`, `digit`, a terminal) are started from argument lists. Flatpak application ids and PackageKit package ids are validated before use, and package ids are only ever ones PackageKit itself returned.
7. **One operation at a time.** A global lock prevents overlapping package transactions from the app.
8. **Rolling releases stay visible.** On Tumbleweed, Slowroll and MicroOS, system upgrades need `zypper dup`, which can ask about conflicts and vendor changes. The app opens it in a terminal so every question is seen and answered; the password goes to `sudo` there, never to the app.
9. **Desktop settings are plain files.** Digit's own options live in `~/.config/digit/config.toml`, written atomically (temporary file and rename).
10. **App theming is opt-in.** `theme_gtk` and `theme_qt` default to false. Digit does not change GTK/Qt configuration, desktop gsettings or toolkit session environment unless requested in Settings. The shell is the only toolkit theme writer; it snapshots original files and explicit gsettings values under `$XDG_STATE_HOME/digit/app-themes` (default `~/.local/state/digit/app-themes`) before enabling a toolkit, and restores them when disabled. Icon and window-button choices apply only on explicit changes in Settings.

### Optional device support

Settings and the shell request explicit consent before invoking the root-owned
`/usr/lib/digit/device-support` through `pkexec`. This one-shot executable ships
with Digit, has no setuid bit and uses the default polkit authorization.
Settings can enable or disable a compiled-in model key. On package removal,
the helper also accepts `cleanup` without arguments. This only removes regular
files whose paths and contents match the built-in rules.
It never executes a shell or reads rule content from the user's installation.
It checks the connected USB ID before enabling, refuses to overwrite custom
rules and removes only matching rule files. The rule grants active local
sessions raw HID access for that USB model. It applies to other applications
in those sessions too. Reconnect the receiver after disabling.


## Store

- **Flatpak** runs from an argument list. Flathub is added for your user, so its apps
  install without a password; a system-wide remote asks polkit.
- **Other distros:** system packages go through PackageKit with `only-trusted`, like Settings.
- **Arch:** packages are installed, removed and updated with `pkexec pacman`, so polkit
  asks for the password. pacman checks repository signatures as configured in
  `pacman.conf`. Package names starting with `-` are refused, and so is removing a
  package from the protected core above.
- **Local package files** (`.pkg.tar.*`, `.deb`, `.rpm`) opened in Store show what they
  are before installing. They are unsigned as a rule, so they install without the
  trusted-only check: `.deb` and `.rpm` through PackageKit, Arch packages with
  `pacman -U` (which accepts unsigned files by default). Only install files you trust.
- **AppImages** run as your user, like any program you download.

## Lock screen

- `digit lock` runs in a separate process named `digit-lock`. It owns the
  [Wayland session lock](https://wayland.app/protocols/ext-session-lock-v1)
  and can run without the shell. Restarting the shell leaves the locker running.
  The shell reconnects to a per-display status socket with no unlock command.
- Only the compositor's lock confirmation counts as locked. If session locking
  is unavailable, Digit reports failure. A preview never secures the session.
- The locker passes your password to a short-lived PAM helper (`digit auth`)
  through a pipe. Both wipe their password buffers. The helper disables core
  dumps and has a 30-second deadline. Digit looks for the `digit`, `swaylock`
  and `login` PAM service files in that order. No external locker is launched.
- With **Unlock keyring** on, which is the default, the same helper then hands a
  password that was right to your own `gnome-keyring-daemon`, over its control
  socket and as GNOME's PAM module does, so the login keyring opens too. The
  socket and the process behind it must be yours. The password is in no argument,
  environment variable or log, and a preview never sends it. A keyring that
  refuses it or doesn't answer in 2 seconds stays closed, and the screen unlocks
  all the same.
- **Lock at login**, off by default, locks as the shell first starts in a session,
  before it draws anything. It doesn't replace a login manager: the session is
  already running behind the lock, with anything your compositor starts itself.
  If the lock isn't confirmed within 5 seconds, Digit says so and the desktop opens
  unlocked.
- With lock on sleep enabled, Digit cancels its own suspend request if the
  compositor hasn't confirmed the lock. For sleep requested elsewhere, the
  shell uses a [logind delay inhibitor](https://systemd.io/INHIBITOR_LOCKS/).
  The system can still suspend when the delay expires. The shell retries on
  resume if confirmation was missing.

### If the lock screen fails

A crashed locker can leave the session locked. Recovery depends on the
compositor. See [Frozen lock screen](troubleshooting.md#frozen-lock-screen)
for console access and recovery options.

## Polkit agent

Digit registers its own polkit authentication agent for the login session (`crates/shell/src/polkit.rs`).

- Only polkitd may start or cancel a request: the D-Bus sender is checked against the owner of `org.freedesktop.PolicyKit1`.
- The dialog takes the keyboard exclusively (layer-shell exclusive mode), so no other client receives what is typed, and it shows which process asked and for which action.
- The password is handed to polkit's own helper (`/run/polkit/agent-helper.socket`, or the setuid helper as a fallback) and never to polkitd or any other process by Digit. It is never written to disk or logs, and its buffer is overwritten right after it is sent.
- Three failed attempts end the request. Escape or Cancel dismisses it, and nothing runs.
- Set `polkit = false` in `config.toml` to leave authentication to another agent.

## Network

Digit has no account, no telemetry and no server of its own. This is what it sends, and
when. Whoever is asked also sees your IP address, as with any web request.

| What | Where | When | Off with |
|---|---|---|---|
| Title and artist of the song that plays | `lrc.red` | The Lyrics widget is on (it's off by default) and has no answer kept, nor the Sonora player, when it plays, a time for each word | **Look up online** in the widget's options, or the widget itself |
| Your city's name, then its coordinates | `open-meteo.com` | A city is set for the weather | Leaving the city empty |
| A request for the calendar | The addresses you subscribed to | Calendars are added | Removing them |
| A request for the cover | The address the player gives for it | A player shows art from the web | Hiding that player |
| A request for the picture | The address it was dragged from | You drop a picture from a browser on the tray | |
| Searches and requests for apps and updates | Your distribution's repositories, Flathub, the AUR, and GitHub or the address in an AppImage for its updates | You use Store or look for updates in Settings | |
| This computer's name, and the files you chose | Devices on your network, over LocalSend or KDE Connect | You open the share panel, and send | |

Lyrics are asked for by name, so only what is a song by one of these is asked for, in any player:

- It's a sound file on this computer (mp3, flac, ogg…). No other file ever is.
- It names an album.
- It's on a site for music (YouTube Music, Spotify, SoundCloud, Apple Music, Deezer, TIDAL,
  Bandcamp, Qobuz, Amazon Music). Chromium-based browsers don't tell the site.
- Its title says so ("Official Music Video", "Lyrics"), or its channel is a VEVO or "- Topic" one.

And what's asked for is kept narrow:

- Nothing longer than 10 minutes, and nothing whose length isn't known, but for sites for
  music in browsers that don't tell it. No Shorts on YouTube, where the browser tells the page.
- An answer is kept in `~/.cache/digit/lyrics`, so a song isn't asked for each time it
  plays. One without a time for each word is asked for again after
  14 days.
- Skipping through songs asks for 10 at most, and then for one every two seconds.
- Only addresses on `https://lrc.red/` are followed from its answers.
- Answers are read as text and never run. Requests use HTTPS only, with a limit on time and size.

## Files

- **Thumbnails** from other apps' thumbnailers run inside `bwrap`, with no network, a
  read-only `/usr` and `/etc`, a clean environment and access only to the one file
  being previewed. Without `bwrap` installed, those thumbnails are skipped.
- **"Show in folder"** requests from other apps (`org.freedesktop.FileManager1`) are
  answered only while Digit runs. The paths they send are opened as files, never run.

## Downloads in the dock

- No browser's own files are read, neither its history nor its list of downloads.
- Browsers with KDE's Plasma Integration extension report their downloads to Digit over the
  session's D-Bus, as `org.kde.JobViewServer`: name, folder, size and speed. The extension
  sends the address too, which Digit ignores. Only the program that reported a download can
  change or end it.
- For other browsers Digit looks at the names and sizes of unfinished files (`.crdownload`,
  `.part`) in your Downloads folder.
- When a download begins, Digit asks the compositor where the focused window and the pointer
  are, for the icon to fly from there.
- The Download Center in Files asks the shell for this list over its socket, which only your
  user can open. Pause, Resume and Cancel go only to the browser that reported the download.
- The last 100 downloads that ended are remembered with name, place, size and time, in memory
  only, until you log out or the shell restarts. **Clear** empties the list and deletes no files.
- Nothing is saved, logged or sent. Turning **Downloads** off under Dock in Settings stops all
  of it. Files then still lists unfinished files in the folder.

## Workspace overview

The overview shows windows with their pictures, on Hyprland. It asks for them through
`ext-image-copy-capture-v1`, as a screen recorder does, only while it's open, and unless **Windows** in
Settings is on Icons only.

- The pictures are made small as they come in. They stay in the shell's memory, are never written to
  disk or given to another program, and are dropped as the overview closes.
- A window left out of screen sharing shows as its icon.
- Hyprland reports these pictures as a program sharing windows. The shell doesn't light its sharing
  light for them, so a program that starts sharing a single window while the overview is open isn't
  told of either. Sharing the whole screen is.

## Clipboard history

- Copies that a password manager marks as such (`x-kde-passwordManagerHint`) are never
  kept. A password copied from an app that doesn't mark it is kept like any other text.
- The history is only in memory unless **Keep after restart** is on in Settings. It is
  off by default.
- With it on, up to 750 copies are saved in `~/.local/state/digit/clipboard`: text, the
  addresses of copied files (not the files) and up to 256 MB of images. Only your user can
  open the folder (mode 0700) and its files (0600). **They are not encrypted.**
- Deleting a copy, or clearing the list, deletes it from the disk too. Turning **Keep
  after restart** off deletes everything saved; turning off only the history itself doesn't.
- **Import from cliphist** runs `cliphist list` and `cliphist decode`, and changes nothing
  in cliphist's own history.
