use overtrue_versionable::*;
use serde_json::{Value, json};

#[tokio::test]
async fn tracks_null_and_removal_separately_and_keeps_untracked_fields() {
    for strategy in [Strategy::Diff, Strategy::Snapshot] {
        let policy = Policy {
            only: ["title", "tag", "private"].map(str::to_owned).into(),
            except: ["private"].map(str::to_owned).into(),
            strategy,
            ..Default::default()
        };
        let store = VersionStore::open(":memory:")
            .await
            .unwrap()
            .with_policy(policy);
        let h = store.history("Post", 42);
        let one = h
            .record(
                json!({"title":"one","tag":null,"private":1}),
                Some("editor"),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            h.record(json!({"title":"one","tag":null,"private":2}), None)
                .await
                .unwrap()
                .is_none()
        );
        let updated = json!({"title":"two","id":42,"private":2});
        let two = h.record(&updated, None).await.unwrap().unwrap();
        assert_eq!(
            one.diff(&two)["tag"],
            Change {
                old: Some(Value::Null),
                new: None
            }
        );
        assert!(!two.attributes.contains_key("private"));
        assert_eq!(
            h.get(one.id).await.unwrap().actor.as_deref(),
            Some("editor")
        );
        assert_eq!(
            h.revert(one.id, &updated).await.unwrap(),
            json!({"title":"one","tag":null,"id":42,"private":2})
        );
        assert_eq!(h.latest().await.unwrap().unwrap().id, two.id);
        assert!(h.version_at(0).await.unwrap().is_none());
        assert_eq!(
            h.version_at(two.created_at).await.unwrap().unwrap().id,
            two.id
        );
        assert!(matches!(
            store.history("User", 42).get(one.id).await,
            Err(Error::NotFound)
        ));
    }
}

#[tokio::test]
async fn pruning_preserves_snapshots_across_reopens() {
    for keep in [1, 2, 4] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.sqlite");
        let store = VersionStore::open(&path)
            .await
            .unwrap()
            .with_policy(Policy {
                keep,
                ..Default::default()
            });
        for i in 0..10 {
            store
                .history("Post", 1)
                .record(json!({"body":{"nested":[1,2]},"count":i}), None)
                .await
                .unwrap();
        }
        drop(store);
        let history = VersionStore::open(&path).await.unwrap().history("Post", 1);
        let all = history.versions().await.unwrap();
        assert_eq!(all.len(), keep);
        for (index, v) in all.iter().enumerate() {
            assert_eq!(v.attributes["count"], 10 - keep + index);
            assert_eq!(v.attributes["body"], json!({"nested":[1,2]}));
        }
        assert_eq!(history.clear().await.unwrap(), keep);
        assert!(history.latest().await.unwrap().is_none());
    }
}

#[tokio::test]
async fn concurrent_writers_serialize_and_skip_duplicate_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.sqlite");
    let a = VersionStore::open(&path)
        .await
        .unwrap()
        .history("Post", "A");
    let b = VersionStore::open(&path)
        .await
        .unwrap()
        .history("Post", "A");
    let (left, right) = tokio::join!(
        a.record(json!({"a":1}), None),
        b.record(json!({"a":1}), None)
    );
    assert_ne!(left.unwrap().is_some(), right.unwrap().is_some());
    assert_eq!(a.versions().await.unwrap().len(), 1);
    assert!(matches!(
        a.record(json!([]), None).await,
        Err(Error::NotObject)
    ));
}

#[tokio::test]
async fn changing_field_policy_does_not_resurrect_old_values() {
    let store = VersionStore::open(":memory:").await.unwrap();
    let all = store.history("Post", 1);
    let filtered = store
        .clone()
        .with_policy(Policy {
            keep: 2,
            except: ["secret".to_string()].into(),
            ..Default::default()
        })
        .history("Post", 1);
    let initial = all
        .record(json!({"title":"A","secret":"old"}), None)
        .await
        .unwrap()
        .unwrap();
    let next = filtered
        .record(json!({"title":"B","secret":"new"}), None)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !all.get(next.id)
            .await
            .unwrap()
            .attributes
            .contains_key("secret")
    );
    assert!(
        !filtered
            .get(initial.id)
            .await
            .unwrap()
            .attributes
            .contains_key("secret")
    );
    filtered.record(json!({"title":"C"}), None).await.unwrap();
    let restored = all
        .revert(next.id, json!({"title":"C","secret":"current"}))
        .await
        .unwrap();
    assert_eq!(restored, json!({"title":"B","secret":"current"}));
}

#[tokio::test]
async fn unchanged_decimal_value_is_not_a_new_version() {
    let h = VersionStore::open(":memory:")
        .await
        .unwrap()
        .history("Point", 1);
    let point = json!({"lat":51.248178375505404_f64});
    h.record(&point, None).await.unwrap();
    assert!(h.record(&point, None).await.unwrap().is_none());
}
