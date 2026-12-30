use laravel::{container::Inject, foundation::Application, testing::MakesHttpRequests};
use overtrue_laravel_versionable::*;
use serde_json::json;

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("VERSIONABLE_DATABASE", ":memory:"),
            ("VERSIONABLE_KEEP", "2"),
            ("VERSIONABLE_EXCEPT", "password, token"),
        ])
        .with_providers(|p| {
            p.add(OvertrueVersionableServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|routes| {
                routes.get("/preview", async |versions: Inject<VersionStore>| {
                    versions
                        .history("Post", 7)
                        .latest()
                        .await
                        .unwrap()
                        .unwrap()
                        .attributes["title"]
                        .to_string()
                });
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn resolves_and_injects_configured_history(app: Application) -> laravel::Result<()> {
    let store = app.resolve::<VersionStore>().await;
    let h = store.history("Post", 7);
    for title in ["First", "Second", "Third"] {
        h.record(
            json!({"title":title,"password":"ignore","token":"ignore"}),
            None,
        )
        .await?;
    }
    let versions = h.versions().await?;
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].attributes.len(), 1);
    assert_eq!(versions[0].attributes["title"], "Second");
    app.get("/preview").await.assert_ok().assert_see("Third");
    Ok(())
}
