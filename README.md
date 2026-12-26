# Roomy

**Virtual Machines that just work**

[![CI](https://github.com/mudlej/roomy/actions/workflows/ci.yml/badge.svg)](https://github.com/mudlej/roomy/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/mudlej/roomy)](https://github.com/mudlej/roomy/releases/latest)
[![Licence: GPL v3](https://img.shields.io/badge/licence-GPLv3-blue)](LICENSE)

Run Linux, Windows 11 and FreeBSD in a window on your Linux computer.

<img src="docs/screenshots/list-and-guest.png" width="100%" alt="Roomy's list of virtual machines with their processor, memory and disk use, next to the window of a running Fedora KDE guest">

## What you can do

- **Download systems inside Roomy.** Pick from 25 Linux distributions and FreeBSD.
- **Work across both systems.** Copy, paste and share folders between them.
- **Stop and carry on later.** Suspend a virtual machine and continue it any time.
- **Close the window without stopping the work.** The virtual machine keeps running in the background.
- **See what each one uses.** Processor, memory and disk use are shown in the list.
- **Turn on GPU acceleration** for smoother graphics in Linux guests. Suspend is not available while it is on.

<img src="docs/screenshots/details.png" width="100%" alt="The details of a running virtual machine: processor, memory and disk use, disk speed and running time">

## Install

Download `roomy-x86_64.AppImage` from the [latest release](https://github.com/mudlej/roomy/releases/latest), then:

    chmod +x roomy-x86_64.AppImage
    ./roomy-x86_64.AppImage

You need a 64-bit Intel or AMD processor with virtualization turned on.

**Supported platforms:** Arch Linux, Fedora, Ubuntu, Debian, openSUSE

## What works in each guest

| | Linux | Windows 11 | FreeBSD |
|---|:---:|:---:|:---:|
| Sound and network | ✓ | ✓ | ✓ |
| Pause and suspend | ✓ | ✓ | ✓ |
| Copy and paste | ✓ | ✓ | ✗ |
| Shared folders | ✓ | ✗ | ✗ |
| Screen follows the window | ✓ | ✗ | ✗ |
| GPU acceleration | ✓ | ✗ | ✗ |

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
