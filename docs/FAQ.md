# Installation and troubleshooting

## Which release do I install?

Use `v0.4.4-pre` or later for the Place quickstart. [`v0.4.4-pre`](https://github.com/hirsel-lang/hirsel/releases/tag/v0.4.4-pre) has Linux x86-64 and ARM64 assets for glibc 2.28 or later. The Apple Silicon asset is still in qualification. For macOS 26 or later, you can install [`v0.4.2-pre`](https://github.com/hirsel-lang/hirsel/releases/tag/v0.4.2-pre) for the standalone workflow.

On Linux, `uname -m` reports `x86_64` or `aarch64`. Check glibc with `getconf GNU_LIBC_VERSION`. On macOS, use `sw_vers -productVersion` to check the OS.

Install from the shell and open a fresh terminal. Confirm your selection with `hirsel version`. For an exact tag, set `HIRSEL_VERSION` as shown in [Building and running](building.md#the-installation). Use the guides shipped with your version if the online docs describe a newer command. `hirsel explain first-day` opens the installed first-day guide.

## Ubuntu on WSL2

Windows 11 with Ubuntu on WSL2 is pending a desktop smoke test. Try the Linux toolchain in the guest. Before installing, check that the release ships an asset for the guest CPU. `v0.4.4-pre` has Linux assets for x86-64 and ARM64.

If you need to install WSL, run the following in an administrator PowerShell window. Restart if prompted. Open the distribution to set up your Linux account.

```powershell
wsl --install -d Ubuntu
```

In PowerShell, check that Ubuntu shows version `2`.

```powershell
wsl -l -v
```

For an existing version `1` distribution, follow [Microsoft's conversion instructions](https://learn.microsoft.com/en-us/windows/wsl/install#upgrade-version-from-wsl-1-to-wsl-2).

In Ubuntu, as your normal user, install the matching Linux release. Keep your project, any local issuer key and the writable Store on Ubuntu's disk under `~/src`. Windows-mounted paths such as `/mnt/c` use a different filesystem.

```sh
uname -m
mkdir -p ~/src
cd ~/src
curl -fsSL https://github.com/hirsel-lang/hirsel/releases/download/v0.4.4-pre/install.sh | env HIRSEL_VERSION=v0.4.4-pre sh
```

Open a new Ubuntu terminal after installation.

```sh
cd ~/src
hirsel version
hirsel new hello
cd hello
hirsel check
hirsel test
hirsel run
```

For Place development, follow the instructions for your installed release. With Microsoft's WSL extension in VS Code, run `code .` from the Ubuntu project directory and add the Hirsel VSIX in that WSL window. If Hirsel lives outside the default prefix, set the remote `hirsel.executable` to the guest path from `command -v hirsel`. See the [extension README](../editors/vscode/README.md).

## Why can't my shell find Hirsel?

Open a new terminal. Run `command -v hirsel` and check for `~/.hirsel/bin` in the result. If the installer skipped startup edits, load the environment file yourself. In Bash or zsh, run `. "$HOME/.hirsel/env"`. In fish, run `source ~/.hirsel/env.fish`. Use the environment file under the prefix you selected if you changed the install directory.

## Why won't the notes page sign in?

In the [Place quickstart](PLACES.md), open the exact loopback link printed by dev. Changing the hostname or port changes the browser Origin. If sign-in expired, run `hirsel dev token` in the project directory and paste the result into the sign-in form. Keep it private.
