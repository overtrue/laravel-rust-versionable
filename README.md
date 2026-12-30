# Versionable for Rust

[overtrue/laravel-versionable](https://github.com/overtrue/laravel-versionable) 的 Rust 实现。按模型类型和主键保存历史，支持字段白名单、黑名单、按时间查询、差异比较、历史恢复和自动保留最近 N 个版本。

需要 Rust 1.99+ 和 Tokio。独立的 `overtrue-versionable` 使用 SQLite，文件由客户端创建，父目录需存在。`overtrue-laravel-versionable` 适配 Laravel for Rust 0.7.0，并导出核心 API。

## 安装

```toml
[dependencies]
overtrue-versionable = "0.1"
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt"] }
```

Laravel 项目可以只安装扩展和框架。也可从 Git 安装，例如 `cargo add overtrue-laravel-versionable --git https://github.com/overtrue/laravel-rust-versionable`。

## 记录与恢复

```rust
use overtrue_versionable::{Policy, VersionStore};
use serde_json::json;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = VersionStore::open(":memory:").await?.with_policy(Policy {
        keep: 20,
        only: ["title", "body"].map(String::from).into(),
        ..Default::default()
    });
    let history = store.history("Post", 42);
    let first = history.record(json!({"title": "草稿", "body": "正文"}), Some("user-1")).await?.unwrap();
    let current = json!({"title": "定稿", "body": "正文", "views": 10});
    let last = history.record(&current, Some("user-2")).await?.unwrap();
    let diff = first.diff(&last);
    assert_eq!(diff["title"].old, Some(json!("草稿")));
    let restored = history.revert(first.id, &current).await?;
    assert_eq!(restored["title"], "草稿");
    assert_eq!(restored["views"], 10);
    Ok(())
}
```

将 `:memory:` 换成数据库文件路径可持久保存。每次传入**完整对象**，缺少的受跟踪字段视为已删除，和显式的 JSON null 有区别。只跟踪顶层字段，嵌套值作为整体比较。建议显式指定白名单，避免记录敏感信息。每份历史记录当时的字段范围。恢复只修改当时和现在都跟踪的字段。更改字段范围也会创建版本。

- `record` 返回新版本。受跟踪字段未改变时返回 `None`。
- `versions` 按写入顺序返回完整快照。`get(id)`、`latest()`、`version_at(unix_seconds)` 分别查询指定版本、最新版本及给定秒末的版本。时间相同时按版本 ID 排序。
- `revert(id, current)` 生成恢复后的 JSON 对象，保留未跟踪字段。验证并保存到业务表后，再对保存结果调用 `record` 记录本次恢复。
- `clear()` 永久删除当前对象的全部历史。保留上限触发时会将最早保留的版本转为独立快照，再删除更早的历史。
- 记录、比较和裁剪位于同一个 SQLite 写事务中。历史库与业务表的事务相互独立。

## Laravel for Rust

```toml
[dependencies]
laravel-rust = { version = "=0.7.0", default-features = false }
overtrue-laravel-versionable = "0.1"
serde_json = "1"
```

在应用的配置链中注册服务提供者。

```rust
use laravel::Application;
use overtrue_laravel_versionable::OvertrueVersionableServiceProvider;

Application::configure().with_providers(|providers| {
    providers.add(OvertrueVersionableServiceProvider);
})
```

在处理函数中注入 `Inject<VersionStore>`，或在应用的模型事件监听器中调用 `laravel::resolve::<VersionStore>().await?`。例如，启用框架数据库功能的项目可以为 `Created<Post>` 和 `Updated<Post>` 分别注册监听器。

```rust
use laravel::event::{Event, listener};
use laravel::model::Updated;
use overtrue_laravel_versionable::VersionStore;
use crate::models::Post;

#[listener]
async fn record_post(event: Event<Updated<Post>>) -> laravel::Result<()> {
    let post = &event.model;
    let store = laravel::resolve::<VersionStore>().await?;
    store.history("Post", post.id).record(
        serde_json::json!({"title": post.title, "body": post.body}), None
    ).await?;
    Ok(())
}
```

| 环境变量 | 默认值 | 用途 |
| --- | --- | --- |
| `VERSIONABLE_DATABASE` | `versions.sqlite` | 默认相对于应用 storage 目录，也支持绝对路径和 `:memory:` |
| `VERSIONABLE_KEEP` | `0` | 每个对象保留的版本数，0 保留全部 |
| `VERSIONABLE_STRATEGY` | `diff` | 初始快照后记录增量，或选 `snapshot` 保存每份快照 |
| `VERSIONABLE_ONLY` | 空 | 逗号分隔的白名单，空表示全部 |
| `VERSIONABLE_EXCEPT` | 空 | 逗号分隔的黑名单，优先于白名单 |

首版由应用显式接入模型事件。批量写入不会触发单模型事件，需自行补记历史。没有复用 PHP 表结构，未实现单版本软删除、HTML 差异渲染或自动写回业务表。

## 验证

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

MIT
