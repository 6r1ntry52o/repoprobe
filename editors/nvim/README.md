# repoprobe for Neovim

## 日本語

`require("repoprobe").setup({ cmd = "repoprobe", restart = <function|nil>, auto_fix = true })` で有効にします。
`auto_fix`（既定 true）は、登録したリポジトリのバッファを初めて開いた時に、裏で `repoprobe fix` を 1 回走らせます（DB の作り直し・写し・索引）。
ローカルのチェックアウトを lazy.nvim で使う設定例:

```lua
{
  dir = "C:\\src\\repoprobe\\editors\\nvim",
  config = function()
    require("repoprobe").setup({
      cmd = "repoprobe",
      -- nil なら clangd のクライアントを自動で再起動します。
      restart = nil,
    })
    vim.opt.statusline:append("%{%v:lua.require'repoprobe'.statusline()%}")
  end,
}
```

`require("repoprobe").statusline()` は今のバッファの登録済みリポジトリだけを表す短い
キャッシュ文字列を返し、対象外では空文字を返します。CLI 実行でエディタを止めません。
`BufEnter`、`DirChanged`、操作後は `vim.system` で非同期更新し、状態の更新は最大 1 秒に
1 回です。待機中または実行中のジョブがある間だけ 1 秒ごとに `jobs --json` を確認し、
なくなるとタイマーを止めて状態をもう 1 回読みます。

`:Repoprobe switch` は今のリポジトリのパターンを選びます。`:Repoprobe db|build|index`
は今のパターンに対して動きます。`:Repoprobe jobs` は最近のジョブを通知し、
`:Repoprobe cancel` は実行中または待ちのジョブを選んで止めます。サブコマンドの補完が
使えます。既定の clangd 再起動では、`clangd` という全クライアントを止め、同じ
`client.config` を使って以前紐付いていた各バッファを終了後に再開します。
`restart` に関数を渡すとこの処理を置き換えます。

ヘッドレス単体テストの正確なコマンド:

```console
nvim --clean --headless -u NONE -c "set rtp^=C:\src\repoprobe\editors\nvim" -l editors/nvim/tests/run.lua
```

統合部分は `REPOPROBE_TEST_ROOT` と `REPOPROBE_CLANGD` の両方がある時だけ動きます。
さらに `REPOPROBE_TEST_PATTERN_A`、`REPOPROBE_TEST_PATTERN_B`、
`REPOPROBE_TEST_SYMBOL`、`LAZYMSBUILD_CLANGD_CONFIG` を使い、パターン切替後に
`workspace/symbol` の検索結果が変わることまで確認します。

## English

Enable the plugin with
`require("repoprobe").setup({ cmd = "repoprobe", restart = <function|nil> })`.
For a local checkout:

```lua
{
  dir = "C:\\src\\repoprobe\\editors\\nvim",
  config = function()
    require("repoprobe").setup({
      cmd = "repoprobe",
      restart = nil,
    })
    vim.opt.statusline:append("%{%v:lua.require'repoprobe'.statusline()%}")
  end,
}
```

`require("repoprobe").statusline()` only returns cached text and never blocks. It is empty
outside registered repositories. `BufEnter`, `DirChanged`, and operations refresh through
`vim.system` no more than once per second. A one-second job timer exists only while jobs are
queued or running; it stops and performs one final status refresh when the work finishes.

`:Repoprobe switch` selects one of the current repository's patterns. `db|build|index`
operate on the current pattern. `jobs` lists recent jobs and `cancel` selects a running or
queued job. Subcommand completion is included. By default, restarting clangd stops every
client named `clangd`, then starts each previously attached buffer again with the same
`client.config` after the old client exits. Passing a `restart` function replaces that logic.

Run the headless unit check exactly as follows:

```console
nvim --clean --headless -u NONE -c "set rtp^=C:\src\repoprobe\editors\nvim" -l editors/nvim/tests/run.lua
```

The integration portion runs only when both `REPOPROBE_TEST_ROOT` and
`REPOPROBE_CLANGD` are set. It also uses `REPOPROBE_TEST_PATTERN_A`,
`REPOPROBE_TEST_PATTERN_B`, `REPOPROBE_TEST_SYMBOL`, and
`LAZYMSBUILD_CLANGD_CONFIG` to verify switching and clangd `workspace/symbol` results.
