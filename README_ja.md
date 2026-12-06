# DuckDB Modules for Modular Agent

プロセス内で動く分析用データベース [DuckDB](https://duckdb.org/) 用のモジュール群です。テーブルや CSV / JSON / Parquet ファイルに対して SQL を実行し、何を問い合わせられるかを言語モデルが SQL を書けるように説明します。

## 機能

- **DuckDB Script** — SQL を実行し、結果をテーブルとして出力
- **DuckDB Schema** — テーブルやデータファイルの列、列の型、サンプル行を、構造化データとプロンプトにそのまま使えるテキストの両方で出力

テーブルは [SQLx モジュール](https://github.com/modular-agent/modular-agent-sqlx)と同じ `{headers, rows}` 形式の値なので、SQLx の **Rows** / **Row** / **Select** / **Display Table** がそのまま使えます。

## インストール

modular-agent モノレポの `custom_modules/` にこのリポジトリを clone します。

```sh
cd modular-agent/custom_modules
git clone https://github.com/modular-agent/modular-agent-duckdb.git
```

続いて ma-config で選択すると、デスクトップアプリや CLI に組み込まれます。

```sh
cargo run --manifest-path tools/ma-config/Cargo.toml -- desktop
cargo run --manifest-path tools/ma-config/Cargo.toml -- cli
```

### DuckDB のリンク方法

既定では、ビルド時に公式のビルド済み DuckDB ライブラリをダウンロードして動的にリンクします。C++ のコンパイルは発生しないのでビルドは速いままです。初回のビルドにはネットワーク接続が必要で、ダウンロードしたものは `target/duckdb-download/` にキャッシュされます。

アプリケーションの実行時にはこのライブラリが必要です（Windows は `duckdb.dll`、Linux は `libduckdb.so`、macOS は `libduckdb.dylib`）。配置はビルドが行うので、手でコピーする必要はありません。

- ビルド時に `target/<profile>/` の実行ファイルの隣へコピーされます。`cargo run`、`cargo test`、実行ファイルの直接起動、`npm run tauri dev` のいずれでも見つかります。
- デスクトップアプリのインストーラには ma-config が含めます。CLI のコンテナイメージにも組み込まれます。

単体で動くバイナリが必要なら、ma-config で `bundled` feature を有効にします。DuckDB をソースからコンパイルして静的にリンクしますが、クリーンビルドはかなり長くなります。

| Feature   | 既定 | 説明 |
| --------- | ---- | ---- |
| `bundled` | オフ | DuckDB をソースからコンパイルして静的にリンクする |

## リクエスト

何を対象にするかを決める設定（`script`、`target`）には、どちらのモジュールも同じ規則を使います。

- 値が入っている設定が常に優先され、入力からは上書きできません。
- 空のままの設定は、入力から読み取ります。

これによりモジュールは 2 通りに使えます。SQL を固定してパラメータを渡す使い方:

```yaml
# DuckDB Script
script: SELECT region, sum(amount) AS total FROM 'sales.csv' WHERE sold_on >= ? GROUP BY region
```

```json
["2026-11-01"]
```

あるいは `script` を空にして、入力で SQL を渡す使い方。たとえば Custom Tool の `tool_in` 出力に直結すれば、言語モデルがクエリを書きます。

```json
{"script": "SELECT region, sum(amount) AS total FROM sales GROUP BY region"}
```

`db` は config でのみ指定でき、入力からデータベースを選ぶことはできません。

構文エラー、存在しないテーブル、存在しないファイルなどでモジュールが失敗すると、エラーは `err` ポートに出力されます。これをツールの結果に戻せば、モデルが DuckDB のメッセージを読んでクエリを直せます。

## データベース接続

| `db`           | 意味 |
| -------------- | ---- |
| （空）         | インメモリデータベース。`db` を空にした DuckDB モジュールすべてが共有し、アプリケーションの終了とともに消えます |
| `path/to/file` | データベースファイル。存在しなければ作成されます |

クエリはデータベースを用意しなくてもデータファイルを直接読めます（`SELECT * FROM 'sales.csv'`）。ファイルの分析だけならインメモリデータベースで足ります。実行をまたいでテーブルを残したいときにデータベースファイルを使ってください。

1 つのデータベースファイルを同時に開けるのは 1 プロセスだけです。

これらのモジュールで実行する SQL には、ファイルの読み書きを含む DuckDB の機能がすべて使えます。言語モデルに SQL を書かせる場合は、変更されても構わないデータを渡すか、先にコピーをインメモリデータベースへ読み込んでください。

## 値

| DuckDB | 値 |
| ------ | --- |
| `BOOLEAN` | boolean |
| `TINYINT` 〜 `BIGINT`、符号なし整数 | integer |
| `HUGEINT`、`UBIGINT`、`UHUGEINT` | integer。64 ビットに収まらない場合は文字列 |
| `FLOAT`、`DOUBLE`、`DECIMAL` | number |
| `VARCHAR`、`ENUM` | string |
| `DATE` | string `2026-11-30` |
| `TIME` | string `12:34:56` |
| `TIMESTAMP` | string `2026-11-30T12:34:56` |
| `TIMESTAMP WITH TIME ZONE` | UTC の string `2026-11-30T12:34:56Z` |
| `INTERVAL` | object `{"months", "days", "nanos"}` |
| `LIST`、`ARRAY` | array |
| `STRUCT`、`MAP` | object |
| `BLOB` | バイト値の array |
| `NULL` | unit |

`DECIMAL` は浮動小数点数になります。桁を正確に保ちたい箇所では SQL 側で `VARCHAR` にキャストしてください。リストや構造体の中にあるタイムゾーン付きタイムスタンプには `Z` が付きません。

## モジュール

### DuckDB Script

| Config   | 型     | 既定値 | 説明 |
| -------- | ------ | ------ | ---- |
| `db`     | string | ""     | -    |
| `script` | text   | ""     | -    |

- **入力**: `value` — 設定済みの `script` に渡すパラメータ。`script` が空の場合は SQL のテキスト、またはリクエストオブジェクト `{"script": "...", "params": [...]}`
- **出力**: `table` — `{"headers": [...], "rows": [[...], ...]}`

パラメータは `?` に順番に束縛されます。配列は `?` 1 つにつき 1 要素、それ以外の値は 1 つの `?` に束縛され、unit の入力は何も束縛しません。パラメータ中の配列やオブジェクトは JSON テキストとして束縛されるので、SQL 側でキャストできます（`?::JSON`、`?::INTEGER[]`）。

スクリプトには `;` で区切った複数の文を書けます。すべての文が実行され、テーブルは最後の文の結果になり、パラメータは最後の文に束縛されます。書き込みを行う文は、変更した行数を `Count` 列で返します。

```yaml
# DuckDB Script
script: |
  CREATE OR REPLACE TABLE sales AS SELECT * FROM 'sales.csv';
  SELECT region, sum(amount) AS total FROM sales GROUP BY region ORDER BY region
```

```json
{"headers": ["region", "total"], "rows": [["east", 160.75], ["west", 80.0]]}
```

### DuckDB Schema

| Config        | 型      | 既定値 | 説明     |
| ------------- | ------- | ------ | -------- |
| `db`          | string  | ""     | -        |
| `target`      | string  | ""     | -        |
| `sample_rows` | integer | 3      | 0: none  |

- **入力**: `value` — トリガー。`target` が空の場合はテーブル名やファイルパス、またはリクエストオブジェクト `{"target": "..."}`
- **出力**: `schema` — テーブルごとに 1 オブジェクト: `{"name": "...", "columns": [{"name": "...", "type": "..."}], "sample": {"headers": [...], "rows": [...]}}`
- **出力**: `text` — 同じ内容のテキスト

`target` にはテーブル名かビュー名、または CSV / JSON / Parquet ファイルのパスを指定します。どのテーブルにも一致しない名前はファイルパスとして扱われます。target が無ければ、データベース内のすべてのテーブルとビューを説明します。target を指定しない入力（DuckDB Script から来たテーブルを含む）は、モジュールを起動するだけです。

各テーブルの名前は、クエリの `FROM` の後にそのまま書ける形になっているので、テキストはそのままプロンプトに入れられます。

```text
Table: 'sales.csv'
Columns:
- region VARCHAR
- amount DOUBLE
- sold_on DATE
Sample rows:
| region | amount | sold_on |
| --- | --- | --- |
| east | 120.5 | 2026-11-01 |
| west | 80.0 | 2026-11-02 |
```

## アーキテクチャ

データベースはファイルの絶対パスをキーに共有され、同じデータベースを指すモジュールは 1 つを使います。ファイルは最後に使われてから 1 分後に閉じられ、インメモリデータベースはアプリケーションが動いている間ずっと残ります。実行のたびに専用の接続を取ってブロッキング用スレッドプールで動かすので、長いクエリがほかの実行を待たせることはありません。

## テスト

```sh
cargo test -p modular-agent-duckdb
```

テストはインメモリデータベースで動き、準備は不要です。

## 主な依存クレート

- [duckdb](https://crates.io/crates/duckdb) — DuckDB の Rust バインディング
- [chrono](https://crates.io/crates/chrono) — 日付とタイムスタンプの整形

## ライセンス

Apache-2.0 OR MIT
