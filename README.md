<p align="center"><img src="assets/splash.svg"></p>

# Madoka Launcher とは

ゆっくりMovieMaker 4（YMM4） / AviUtl（ExEdit0 / ExEdit2） / NeoUtl / Freya NLE / MacUtl / Zerium / SVVM / Beutl 専用の、バージョン・プラグイン・インスタンス管理アプリです。

動画編集ソフト本体及び拡張プラグインのダウンロードと整理を簡単に行えます。

Madoka Launcher は完全無料・自由・オープンソースです。広告やトラッキング等は一切ありません。

類似の他アプリとの違いは以下の通りです。
- 複数の動画編集ソフトの管理
- 複数のインスタンスの管理
- Windows 以外に対応

# 対応ソフト

| | YMM4 | YMM4 Lite | ExEdit0 | ExEdit2 | NeoUtl | Freya NLE | MacUtl | Zerium | SVVM | Beutl |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **バージョン管理** | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ |
| **インスタンス管理** | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ | ✅️ |
| **プラグイン管理** | ✅️（[饅頭遣いのおもちゃ箱](https://manjubox.net/ymm4/)参照） | ✅️（[饅頭遣いのおもちゃ箱](https://manjubox.net/ymm4/)参照） | ✅️（[apm-data](https://github.com/team-apm/apm-data) 参照） | ✅️（[aviutl2-catalog-data](https://github.com/Neosku/aviutl2-catalog-data) 参照） | ❌️ | ❌️ | ❌️ | ❌️ | ✅️（[SVVM catalog-v2](https://raw.githubusercontent.com/code-onigiri/SVVM/main/plugins/catalog-v2.json) 参照） | ✅️（[Beutl ストア](https://beutl.beditor.net/ja/store)参照。有料パッケージはブラウザでの購入が必要） |

# ダウンロード・インストール

[zexium.org](https://zexium.org/madoka) から Madoka Launcher を入手できます。

| OS | インストーラー形式 | ポータブル形式 |
| --- | --- | --- |
| Windows | `-windows-setup.exe`（Inno Setup、ユーザー単位） | `-windows-x86_64.zip` |
| macOS | `-macos-apple-silicon.dmg` / `-macos-intel.dmg` | `-macos-arm64.zip` / `-macos-x86_64.zip` |
| Linux | `-linux.AppImage` | `-linux-x86_64.tar.gz` |

いずれも未署名のため、Windows SmartScreen / macOS Gatekeeper の警告が出る場合があります。AppImage はシステムライブラリを同梱しないため、ホストに `libwebkit2gtk-4.1` と `libgtk-3` が必要です。自己更新は、Windows / Linux ポータブルと Windows インストーラーでは実行ファイルを、AppImage では `.AppImage` ファイル自体を、macOS では `.app` バンドル全体を置き換えます。

Windows、Linux 及び macOS に対応しています。macOS では Freya NLE、MacUtl（Apple Silicon 限定）、Zerium（Apple Silicon 限定）、Beutl を管理できます。

Linux の Zerium は AppImage 内蔵の自動更新が有効なため、起動後に記録上の版より新しくなる場合があります。

Beutl はインスタンスごとに `BEUTL_HOME` を分離します。Windows 版は公式インストーラをサイレント実行するため、レジストリのアンインストール項目と `.bep` 関連付けが書き込まれます。

# ビルド

| OS | 開発環境 |
| --- | --- |
| Linux | Arch Linux 系推奨（Ubuntu も多分通る） |
| Windows | MSYS2 推奨（MSVC も多分通る） |
| macOS | Xcode Command Line Tools。配布用 `.app` は `bash scripts/package-macos.sh` で作成 |

`cargo build --release` だけ。

`git`, `rust` 等は各自インストールしてください。

# よくある質問

<details><summary>バージョン管理とは</summary>

動画編集ソフトウェア本体のインストール、更新、削除等を簡単に行えます。

</details>

<details><summary>インスタンス管理とは</summary>

複数の実行環境を一箇所で作成、実行、削除等できます。

</details>

<details><summary>プラグイン管理とは</summary>

プラグインや拡張等のインストール、更新、削除等を簡単に行えます。

</details>

<details><summary>Madoka Launcher は ゆっくりMovieMaker や AviUtl の公式ですか</summary>

いいえ。Madoka チームは ゆっくりMovieMaker や AviUtl とは直接関係のない、有志による非営利チームです。

</details>

<details><summary>Windows 以外でも AviUtl や YMM4 を動作させることができますか</summary>

Madoka Launcher は現在、Wine 等の互換レイヤーや QEMU 等のエミュレーターによる Windows 以外の OS における Windows 専用のソフトウェアを動作させる機能は搭載しておりません。

NeoUtl と SVVM は Linux に、Freya NLE と Zerium は Linux と macOS に、MacUtl は macOS に対応していますから、これらをご活用下さい。

</details>

<details><summary>プラグインや本体の更新をどの様に検出しているのですか</summary>

| ソフト名 | 参照元 |
| --- | --- |
| ExEdit0 | AviUtlのお部屋、AviUtl Package Manager 提供のリポジトリ |
| ExEdit2 | AviUtlのお部屋、AviUtl2 カタログ提供のリポジトリ |
| YMM4 及び YMM4 Lite | 饅頭遣いのおもちゃ箱、GitHub 上のリポジトリ |
| NeoUtl | Codeberg 上のリポジトリ |
| Freya NLE | GitHub 上のリポジトリ |
| Zerium | GitHub 上のリポジトリ |
| SVVM | GitHub 上のリポジトリ |

AviUtl 本体と ExEdit0 の版の一覧は、AviUtlのお部屋の履歴ページのみから作成します。AviUtl Package Manager 提供のリポジトリは、アーカイブとファイルのハッシュ、及びプラグインの一覧に使用します。

全ての対応ソフトウェアについて Madoka は独自のデータベースを持ちませんから、最新への追従が容易になっています。

</details>
