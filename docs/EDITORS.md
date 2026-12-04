# Editor setup

Install Hirsel and run `hirsel --version` to check that the executable is on
PATH. `hirsel lsp` serves the Language Server Protocol over standard input and
output. Editor clients start the command when you open a Hirsel file.

## VS Code and Cursor

In VS Code, look for the extension ID `hirsel.hirsel` in the Extensions view.
Cursor users can look for the same ID in Open VSX.
[VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=hirsel.hirsel) ·
[Open VSX](https://open-vsx.org/extension/hirsel/hirsel)

To install a release directly, download `hirsel-VERSION.vsix` from the Assets
section of an `editor-vVERSION` release. In either editor, run **Extensions:
Install from VSIX...** from the command palette and select the file.
[GitHub Releases](https://github.com/hirsel-lang/hirsel/releases)

Open a `.hirsel` or `.hcfg` file. The Hirsel status bar item shows the language
server state. Click it to open the Hirsel output channel. The extension searches
PATH, `~/.local/bin`, then `~/.cargo/bin`. To select a specific executable, set
`hirsel.executable` to its absolute path in your user settings.

## Neovim

Use Neovim 0.11 or later and a C compiler. From the Hirsel checkout, build the
Tree-sitter parsers for your machine.

```sh
editors/nvim/scripts/install-parser.sh
```

In `init.lua`, add the adapter to your runtime path and enable the server.

```lua
vim.opt.runtimepath:prepend("/path/to/hirsel/editors/nvim")
vim.api.nvim_create_autocmd("FileType", {
  pattern = { "hirsel", "hirsel_data" },
  callback = function(args)
    vim.treesitter.start(args.buf)
  end,
})
vim.lsp.enable("hirsel")
```

Open a `.hirsel` or `.hcfg` file under the project's `hirsel.hcfg`.
The adapter also documents format on save.
[Neovim adapter](https://github.com/hirsel-lang/hirsel/tree/main/editors/nvim)

## Zed

Install Rust with rustup and make `hirsel` available on Zed's PATH. In Zed, run
**zed: install dev extension** from the command palette and select `editors/zed`
in your Hirsel checkout. Zed builds the extension and fetches the pinned
Tree-sitter parsers. Open a `.hirsel` or `.hcfg` file to start the server.
[Zed adapter](https://github.com/hirsel-lang/hirsel/tree/main/editors/zed)
