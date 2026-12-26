<div align="center">

<img src="https://cdn.jsdelivr.net/gh/mudlej/roomy@9b91f857001e7242908f0b7d601162df30ac3f0e/packaging/com.mudlej.Roomy.svg" width="110" alt="Roomy logo"/>

# Roomy

**Virtual Machines that just work**

Run Linux, Windows 11 and FreeBSD in a window on your Linux computer. Made by [Mudlej](https://mudlej.com).

[![CI](https://github.com/mudlej/roomy/actions/workflows/ci.yml/badge.svg)](https://github.com/mudlej/roomy/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/mudlej/roomy)](https://github.com/mudlej/roomy/releases/latest)
[![Licence: GPL v3](https://img.shields.io/badge/licence-GPLv3-blue)](LICENSE)

</div>

<img src="https://cdn.jsdelivr.net/gh/mudlej/roomy@9b91f857001e7242908f0b7d601162df30ac3f0e/docs/screenshots/list-and-guest.png" width="100%" alt="Roomy's list of virtual machines with their processor, memory and disk use, next to the window of a running Fedora KDE guest">

## Install

Download `roomy-x86_64.AppImage` from the [latest release](https://github.com/mudlej/roomy/releases/latest), then:

    chmod +x roomy-x86_64.AppImage
    ./roomy-x86_64.AppImage

You need a 64-bit Intel or AMD processor with virtualization turned on.

**Supported platforms:** Arch Linux, Fedora, Ubuntu, Debian, openSUSE

## What you can do

- **Download systems inside Roomy.** Pick from 25 Linux distributions and FreeBSD.
- **Work across both systems.** Copy, paste and share folders between them.
- **Stop and carry on later.** Suspend a virtual machine and continue it any time.
- **Close the window without stopping the work.** The virtual machine keeps running in the background.
- **See what each one uses.** Processor, memory and disk use are shown in the list.
- **Turn on GPU acceleration** for smoother graphics in Linux guests. Suspend is not available while it is on.

## Settings

| Setting | What it does |
|---|---|
| Processors | How many of your computer's processors it can use |
| Memory | How much of your computer's memory it gets |
| Disk | How large its disk can get. It can be made larger later |
| GPU acceleration | Smoother graphics in Linux guests |
| Network | Internet access through your computer |
| Clipboard sharing | Copy and paste text in both directions |
| Microphone | Lets the guest hear your microphone |
| Shared folders | Folders from your computer that open inside the guest |
| Forwarded ports | Reach a server in the guest from your computer |
| Picture in the list | Shows the guest's screen or its system's logo |

<table>
  <tr>
    <td width="50%"><img src="https://cdn.jsdelivr.net/gh/mudlej/roomy@9b91f857001e7242908f0b7d601162df30ac3f0e/docs/screenshots/settings-hardware.png" alt="Creating a virtual machine: name, guest system, installation image, and sliders for processors, memory and disk"></td>
    <td width="50%"><img src="https://cdn.jsdelivr.net/gh/mudlej/roomy@9b91f857001e7242908f0b7d601162df30ac3f0e/docs/screenshots/settings-features.png" alt="Creating a virtual machine: GPU acceleration, network, clipboard and microphone switches, and a shared folder with its place in the guest"></td>
  </tr>
</table>

## What works in each guest

| | Linux | Windows 10 and 11 | FreeBSD |
|---|:---:|:---:|:---:|
| Sound and network | ✅ | ✅ | ✅ |
| Pause and suspend | ✅ | ✅ | ✅ |
| Copy and paste | ✅ | ✅ | ❌ |
| Shared folders | ✅ | ❌ | ❌ |
| Guest screen resizes with the window | ✅ | ❌ | ❌ |
| GPU acceleration | ✅ | ❌ | ❌ |

## From a terminal

    ./roomy-x86_64.AppImage doctor     # check this computer
    ./roomy-x86_64.AppImage setup      # install what is missing
    ./roomy-x86_64.AppImage update     # install the newest release
    ./roomy-x86_64.AppImage --help     # everything else, including managing virtual machines

## Building from source

    ./first_time_setup.sh
    just run        # build and open the window
    just check      # formatting, lints and tests
    just appimage   # the single-file release, in work/dist

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
