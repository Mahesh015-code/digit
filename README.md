<div align="center">

<a href="https://digit.rocks/"><img src="docs/wordmark.svg" width="152" alt="digit"></a>

**A Wayland desktop for Hyprland and niri, built with Rust and GTK 4.**

[digit.rocks](https://digit.rocks/) &emsp; [Install](#install) &emsp; [Shortcuts](https://digit.rocks/shortcuts/) &emsp; [Customize](https://digit.rocks/customize/)

</div>

## Highlights

- **[Handpicked presets in Settings](https://digit.rocks/#yours).** Choose gaps,
  corners and shadows from visual previews without juggling sliders or pixel values.
  A single choice like **Tight** sets the spacing both between windows and at the
  edges of your screen.
- **[Configure your compositor in Settings](https://digit.rocks/#compositor).** Arrange
  monitors, change keybindings and set window rules. Digit saves these changes to
  its own Hyprland or niri config under `~/.config/digit/`. **Your compositor config
  stays untouched.** You can switch back to your usual session at login.
- **[Sync RGB lighting with your accent](https://digit.rocks/#colors).** Choose a color
  or let Digit pick one from your wallpaper. With [OpenRGB](docs/install.md#optional-rgb-lighting),
  supported devices can follow every accent change. GTK and Qt apps can use the same palette.
- **[Automate your desktop with Modes](https://digit.rocks/#modes).** Set Work mode
  to change your wallpaper, silence notifications and pin your work apps to the dock
  when you join the office Wi-Fi. Switch modes manually, on a schedule or while an
  app is open. Your usual settings return when the mode ends.
- **[Lyrics on your wallpaper](https://digit.rocks/#lyrics).** Watch the words move
  in time with your music. Digit reads local lyric files and can look up missing
  lyrics on [lrc.red](https://lrc.red).
- **[Send files from the notch](https://digit.rocks/#tray).** Drop files on the notch
  to send them to a nearby phone or computer via LocalSend or KDE Connect.
  You can also leave them in the tray, switch windows and drag them into another app.

Digit also includes a menu bar, Spotlight search, Control Center, a lock screen,
Files, Store, screenshots and a screen recorder with instant replay.

## Install

Choose your distribution below or [get commands for your compositor](https://digit.rocks/install/).

<details>
<summary><strong>Arch Linux</strong> (AUR)</summary>

```bash
yay -S digit-git
```

If you don't have a compositor yet, run `yay -S digit-git hyprland` or
`yay -S digit-git niri` instead.

</details>

<details>
<summary><strong>Fedora 44+</strong> (COPR)</summary>

```bash
sudo dnf copr enable elrondforwin/digit
sudo dnf install digit-git
```

If neither compositor is installed, the package pulls in Hyprland.
For niri, use `sudo dnf install digit-git niri` in the second step.

</details>

<details>
<summary><strong>openSUSE Tumbleweed</strong> (COPR)</summary>

```bash
sudo zypper addrepo --refresh https://copr.fedorainfracloud.org/coprs/elrondforwin/digit-opensuse/repo/opensuse-tumbleweed/elrondforwin-digit-opensuse-opensuse-tumbleweed.repo
sudo zypper install digit-git
```

If neither compositor is installed, the package pulls in Hyprland.
For niri, use `sudo zypper install digit-git niri` in the second step.

</details>

### Building from source

<details>
<summary>Dependencies and build commands for all three distributions</summary>

You'll need Rust 1.97+, GTK 4.18+, gtk4-layer-shell 1.2+ and Wayland development
libraries. The commands below install Hyprland. For niri, replace
`hyprland xdg-desktop-portal-hyprland` with
`niri xdg-desktop-portal-gnome xwayland-satellite`.

**Arch Linux**

```bash
sudo pacman -S --needed git base-devel rust gtk4 gtk4-layer-shell \
  wtype slurp playerctl upower polkit gvfs xdg-desktop-portal-gtk \
  hyprland xdg-desktop-portal-hyprland
```

**Fedora 44+** (skip the COPR for niri)

```bash
sudo dnf copr enable lionheartp/Hyprland
sudo dnf install git make gcc cargo gtk4-devel gtk4-layer-shell-devel wayland-devel \
  wtype slurp playerctl upower polkit gvfs xdg-desktop-portal-gtk \
  hyprland xdg-desktop-portal-hyprland
```

**openSUSE Tumbleweed**

```bash
sudo zypper install git make gcc cargo gtk4-devel gtk4-layer-shell-devel wayland-devel \
  wtype slurp playerctl upower polkit gvfs xdg-desktop-portal-gtk \
  hyprland xdg-desktop-portal-hyprland xwayland
```

Build as your regular user, then install to `/usr/local`.

```bash
git clone https://github.com/altugcetin/digit.git
cd digit
make
sudo make install
```

</details>

See the [installation guide](docs/install.md) for optional packages, updates and removal.

## First login

Log out and select **Hyprland with Digit** or **niri with Digit** on the login screen.

| Shortcut | Action |
| --- | --- |
| `Alt+Space` | Search apps, windows and files with Spotlight |
| `Super+Space` | Open the notch |
| `Alt+C` | Open Control Center to switch modes |
| `Super+W` | Choose a wallpaper |
| `Alt+,` | Open Settings |
| `Super+K` | Show your shortcuts |

To add your own compositor rules, edit `~/.config/digit/hyprland/user.lua` or
`~/.config/digit/niri/user.kdl`. Digit loads your file last and never overwrites it.

[Modes](https://digit.rocks/customize/#modes) &emsp; [Hooks](https://digit.rocks/customize/#hooks) &emsp; [Command line](https://digit.rocks/customize/#cli) &emsp; [Security](docs/security.md)

Digit is [MIT licensed](LICENSE). Fonts and third-party components retain their own licenses.
