//! Two companies on one instance see nothing of each other (TEAM-59).

mod common;

use axum::http::{Method, StatusCode};
use common::{join_org, keys, other_org, test_app, Client};
use hub_server::build_router;
use serde_json::{json, Value};

/// Organization 1 with its administrator and project WEB holding WEB-1, and organization 2
/// with its administrator and project OTH holding OTH-1.
struct Scene {
    app: hub_app::App,
    first: Client,
    second: Client,
}

async fn scene() -> Scene {
    let app = test_app(Vec::new());
    let mut first = Client::new(build_router(app.clone()));
    first.setup(false).await;
    first.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;

    let (mut second, _) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    second.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Secret plan" })).await;

    Scene { app, first, second }
}

/// What a refusal looks like, so that one about something of the other company can be compared
/// with one about something that does not exist at all.
async fn refusal(client: &mut Client, method: Method, path: &str) -> (StatusCode, Value) {
    let (status, body) = client.send(method, path, None).await;
    assert_ne!(status, StatusCode::OK, "{path} answered {body}");

    (status, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_company_lists_only_its_own_projects() {
    let mut scene = scene().await;

    assert_eq!(keys(&scene.first.get("/api/projects").await), ["WEB"]);
    assert_eq!(keys(&scene.second.get("/api/projects").await), ["OTH"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_of_the_other_company_looks_like_one_that_does_not_exist() {
    let mut scene = scene().await;

    for (theirs, nowhere) in [
        ("/api/projects/WEB", "/api/projects/NONE"),
        ("/api/issues/WEB-1", "/api/issues/NONE-1"),
        ("/api/projects/WEB/board", "/api/projects/NONE/board"),
        ("/api/projects/WEB/sprints", "/api/projects/NONE/sprints"),
    ] {
        assert_eq!(
            refusal(&mut scene.second, Method::GET, theirs).await,
            refusal(&mut scene.second, Method::GET, nowhere).await,
            "{theirs} tells that it exists"
        );
    }

    let (status, _) = scene.second.send(Method::POST, "/api/issues", Some(json!({ "projectKey": "WEB", "summary": "Sneaked in" }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = scene.second.send(Method::PATCH, "/api/projects/WEB", Some(json!({ "name": "Taken over" }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an administrator of the instance is no administrator of another company's project");
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_in_both_companies_sees_only_the_one_they_are_signed_in_to() {
    let mut scene = scene().await;
    let (mut both, both_id) = scene.first.member("Bartosz Both", "both@example.com").await;
    join_org(&scene.app, 2, both_id);

    assert_eq!(keys(&both.get("/api/projects").await), ["WEB"]);
    assert_eq!(both.refused(Method::GET, "/api/issues/OTH-1", None).await, StatusCode::NOT_FOUND);
    assert_eq!(scene.second.refused(Method::GET, "/api/issues/WEB-1", None).await, StatusCode::NOT_FOUND);
}

/// The ids of the people a list holds.
fn ids(value: &Value) -> Vec<i64> {
    value.as_array().expect("a list").iter().map(|person| person["id"].as_i64().expect("an id")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_people_of_the_other_company_stay_unknown() {
    let mut scene = scene().await;
    let (_, anna_id) = scene.first.member("Anna Nowak", "anna@example.com").await;
    let olga_id = scene.second.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let nobody = 9999;

    assert_eq!(ids(&scene.second.get("/api/users").await), [olga_id]);
    assert_eq!(ids(&scene.second.get("/api/bootstrap").await["users"]), [olga_id]);
    assert!(!ids(&scene.first.get("/api/users").await).contains(&olga_id));
    let access = scene.second.get("/api/admin/access").await;
    let with_access: Vec<i64> = access.as_array().unwrap().iter().map(|row| row["userId"].as_i64().unwrap()).collect();
    assert_eq!(with_access, [olga_id]);

    // Nobody of the first company can be changed, assigned, made a member or a lead, or invited
    // from the second; each answer is the one for an id that belongs to nobody.
    for (method, path, body) in [
        (Method::PATCH, "/api/users/{}", json!({ "name": "Renamed" })),
        (Method::PATCH, "/api/issues/OTH-1", json!({ "assigneeId": "{}" })),
        (Method::PATCH, "/api/issues/OTH-1", json!({ "reporterId": "{}" })),
        (Method::POST, "/api/issues", json!({ "projectKey": "OTH", "summary": "Theirs", "reporterId": "{}" })),
        (Method::PUT, "/api/projects/OTH/members/{}", json!({ "role": "member" })),
        (Method::PATCH, "/api/projects/OTH", json!({ "leadId": "{}" })),
        (Method::POST, "/api/users/{}/password-link", json!({ "language": "en" })),
    ] {
        let fill = |id: i64| {
            let body = serde_json::to_string(&body).unwrap().replace("\"{}\"", &id.to_string());
            (path.replace("{}", &id.to_string()), serde_json::from_str::<Value>(&body).unwrap())
        };
        let (theirs_path, theirs_body) = fill(anna_id);
        let (nowhere_path, nowhere_body) = fill(nobody);
        let theirs = scene.second.send(method.clone(), &theirs_path, Some(theirs_body)).await;
        let nowhere = scene.second.send(method.clone(), &nowhere_path, Some(nowhere_body)).await;

        assert_ne!(theirs.0, StatusCode::OK, "{method} {theirs_path} answered {}", theirs.1);
        assert_eq!(theirs, nowhere, "{method} {theirs_path} tells that the person exists");
    }

    let anna = scene.first.get("/api/users").await;
    assert!(anna.as_array().unwrap().iter().any(|person| person["id"] == anna_id && person["name"] == "Anna Nowak"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_does_not_change_the_account_of_somebody_who_is_in_another_too() {
    let mut scene = scene().await;
    let (_, both_id) = scene.first.member("Bartosz Both", "both@example.com").await;
    join_org(&scene.app, 2, both_id);

    let (status, _) = scene.second.send(Method::PATCH, &format!("/api/users/{both_id}"), Some(json!({ "role": "admin" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the role on the instance is not a company's to give");
    // The role in the company is the company's own (TEAM-62): it changes there and nowhere else.
    let owner = scene.second.patch(&format!("/api/users/{both_id}"), json!({ "orgRole": "owner" })).await;
    assert_eq!(owner["orgRole"], "owner");
    let first = scene.first.get("/api/users").await;
    let in_first = first.as_array().unwrap().iter().find(|person| person["id"] == both_id).unwrap().clone();
    assert_eq!((in_first["orgRole"].as_str(), in_first["role"].as_str()), (Some("member"), Some("member")), "{in_first}");
    // So is whether they are active there: switched off in the second company, they stay active
    // in the first.
    let off = scene.second.patch(&format!("/api/users/{both_id}"), json!({ "active": false })).await;
    assert_eq!(off["active"], false);
    let first = scene.first.get("/api/users").await;
    assert_eq!(first.as_array().unwrap().iter().find(|person| person["id"] == both_id).unwrap()["active"], true);
    scene.second.patch(&format!("/api/users/{both_id}"), json!({ "active": true })).await;
    let elsewhere = |answer: (StatusCode, Value)| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        answer.1["error"]["message"].as_str().unwrap_or("").contains("belongs to another organization too")
    };
    let renamed = scene.second.send(Method::PATCH, &format!("/api/users/{both_id}"), Some(json!({ "name": "Renamed" }))).await;
    assert_eq!(renamed.0, StatusCode::FORBIDDEN, "the name is the account's, which only the person changes");
    // Somebody who never signed in can be invited; accepting sets the account's address and
    // password, in the first company too.
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE user SET password_hash = NULL WHERE id = ?1", [both_id])?)).unwrap();
    let invitation = json!({ "email": "taken.over@example.com", "language": "en" });
    let invited = scene.second.send(Method::POST, &format!("/api/users/{both_id}/invitation"), Some(invitation)).await;
    assert!(elsewhere(invited), "only a company that has the person to itself invites them");
    let unchanged = scene.second.patch(&format!("/api/users/{both_id}"), json!({ "name": "Bartosz Both" })).await;
    assert_eq!(unchanged["name"], "Bartosz Both", "a form sent back as it was changes nothing");

    let assigned = scene.second.patch("/api/issues/OTH-1", json!({ "assigneeId": both_id })).await;
    assert_eq!(assigned["assigneeId"], both_id, "somebody of both companies works in either");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_does_not_tell_what_the_other_company_has() {
    let mut scene = scene().await;

    // Names that exist only in the first company.
    scene.first.post("/api/projects/WEB/sprints", json!({ "name": "Launch week" })).await;
    scene.first.post("/api/projects/WEB/versions", json!({ "name": "Spring release" })).await;
    scene.first.post("/api/projects/WEB/statuses", json!({ "name": "Legal check", "category": "in_progress" })).await;

    for (theirs, nowhere) in [
        ("project = WEB", "project = NONE"),
        ("assignee = \"admin@example.com\"", "assignee = \"nobody@example.com\""),
        ("key = WEB-1", "key = NONE-1"),
        ("sprint = \"Launch week\"", "sprint = \"Nowhere week\""),
        ("fixVersion = \"Spring release\"", "fixVersion = \"Nowhere release\""),
        ("status = \"Legal check\"", "status = \"Nowhere check\""),
    ] {
        let theirs_error = scene.second.get(&format!("/api/search?q={}", encode(theirs))).await["error"]["message"].clone();
        let nowhere_error = scene.second.get(&format!("/api/search?q={}", encode(nowhere))).await["error"]["message"].clone();
        let shape = |message: &Value, name: &str| message.as_str().map(|text| text.replace(name, "…"));

        assert_eq!(
            shape(&theirs_error, theirs.split(" = ").nth(1).unwrap().trim_matches('"')),
            shape(&nowhere_error, nowhere.split(" = ").nth(1).unwrap().trim_matches('"')),
            "{theirs} tells that it exists"
        );
    }

    assert!(scene.second.search_keys("summary ~ plan").await.iter().all(|key| key.starts_with("OTH")));
}

fn encode(query: &str) -> String {
    query.bytes().map(|byte| if byte.is_ascii_alphanumeric() { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_filters_and_notifications_stay_in_their_company() {
    let mut scene = scene().await;
    scene.first.post("/api/filters", json!({ "name": "Everything open", "query": "category != done", "shared": true })).await;
    let (mut both, both_id) = scene.first.member("Bartosz Both", "both@example.com").await;
    join_org(&scene.app, 2, both_id);
    scene
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO notification (user_id, kind, text, created_at, org_id) VALUES (?1, 'note', 'From the other company', '2026-01-01', 2)",
                [both_id],
            )?;
            Ok(())
        })
        .unwrap();

    assert_eq!(scene.second.get("/api/filters").await, json!([]));
    assert_eq!(both.get("/api/filters").await.as_array().unwrap().len(), 1);
    assert_eq!(both.get("/api/notifications").await, json!([]), "signed in to the first company, one hears nothing of the second");

    both.post("/api/notifications/read", json!({})).await;
    let unread: i64 = scene
        .app
        .read(|connection| Ok(connection.query_row("SELECT count(*) FROM notification WHERE org_id = 2 AND read_at IS NULL", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(unread, 1, "marking everything read in one company leaves the other's news unread");
}

#[tokio::test(flavor = "multi_thread")]
async fn sprints_versions_links_and_parents_of_the_other_company_look_absent() {
    let mut scene = scene().await;
    let sprint = scene.first.post("/api/projects/WEB/sprints", json!({ "name": "Launch week" })).await["id"].as_i64().unwrap();
    let version = scene.first.post("/api/projects/WEB/versions", json!({ "name": "Spring release" })).await["id"].as_i64().unwrap();
    scene.first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Second" })).await;
    scene.first.post("/api/issues/WEB-1/links", json!({ "type": "blocks", "targetKey": "WEB-2" })).await;
    let link = scene.first.get("/api/issues/WEB-1").await["links"][0]["id"].as_i64().unwrap();
    let filter = scene.first.post("/api/filters", json!({ "name": "Mine", "query": "assignee = currentUser()", "shared": false })).await["id"].as_i64().unwrap();
    let nobody = 9999;

    for (method, theirs, nowhere, body) in [
        (Method::PATCH, format!("/api/sprints/{sprint}"), format!("/api/sprints/{nobody}"), Some(json!({ "name": "Taken" }))),
        (Method::DELETE, format!("/api/sprints/{sprint}"), format!("/api/sprints/{nobody}"), None),
        (Method::PATCH, format!("/api/versions/{version}"), format!("/api/versions/{nobody}"), Some(json!({ "name": "Taken" }))),
        (Method::GET, format!("/api/versions/{version}/notes"), format!("/api/versions/{nobody}/notes"), None),
        (Method::DELETE, format!("/api/links/{link}"), format!("/api/links/{nobody}"), None),
        (Method::PATCH, format!("/api/filters/{filter}"), format!("/api/filters/{nobody}"), Some(json!({ "name": "Taken", "query": "", "shared": true }))),
        (Method::POST, "/api/issues/OTH-1/links".to_string(), "/api/issues/OTH-1/links".to_string(), None),
    ] {
        if theirs == nowhere {
            continue;
        }
        let theirs_answer = scene.second.send(method.clone(), &theirs, body.clone()).await;
        let nowhere_answer = scene.second.send(method.clone(), &nowhere, body).await;

        assert_ne!(theirs_answer.0, StatusCode::OK, "{method} {theirs} answered {}", theirs_answer.1);
        assert_eq!(theirs_answer, nowhere_answer, "{method} {theirs} tells that it exists");
    }

    let link_to = |key: &str| json!({ "type": "blocks", "targetKey": key });
    let theirs = scene.second.send(Method::POST, "/api/issues/OTH-1/links", Some(link_to("WEB-1"))).await;
    let nowhere = scene.second.send(Method::POST, "/api/issues/OTH-1/links", Some(link_to("NONE-1"))).await;
    assert_eq!(theirs.0, nowhere.0);
    assert_eq!(theirs.1["error"]["message"].as_str().map(|text| text.replace("WEB-1", "…")), nowhere.1["error"]["message"].as_str().map(|text| text.replace("NONE-1", "…")));

    let under = |key: &str| json!({ "projectKey": "OTH", "summary": "Child", "type": "Subtask", "parentKey": key });
    let theirs = scene.second.send(Method::POST, "/api/issues", Some(under("WEB-1"))).await;
    let nowhere = scene.second.send(Method::POST, "/api/issues", Some(under("NONE-1"))).await;
    assert_eq!(theirs.0, nowhere.0);
    assert_eq!(theirs.1["error"]["message"].as_str().map(|text| text.replace("WEB-1", "…")), nowhere.1["error"]["message"].as_str().map(|text| text.replace("NONE-1", "…")));

    assert_eq!(scene.first.get("/api/issues/WEB-1").await["links"].as_array().unwrap().len(), 1, "the link is still there");

    // Unfinished work is moved to a sprint or a version of the other company as to none at all.
    let own_sprint = scene.second.post("/api/projects/OTH/sprints", json!({ "name": "Ours" })).await["id"].as_i64().unwrap();
    scene.second.post(&format!("/api/sprints/{own_sprint}/start"), json!({})).await;
    let own_version = scene.second.post("/api/projects/OTH/versions", json!({ "name": "Ours" })).await["id"].as_i64().unwrap();
    for (path, theirs, nowhere) in [
        (format!("/api/sprints/{own_sprint}/complete"), json!({ "moveTo": sprint }), json!({ "moveTo": nobody })),
        (format!("/api/versions/{own_version}/release"), json!({ "released": true, "moveTo": version }), json!({ "released": true, "moveTo": nobody })),
    ] {
        let theirs_answer = scene.second.send(Method::POST, &path, Some(theirs)).await;
        let nowhere_answer = scene.second.send(Method::POST, &path, Some(nowhere)).await;

        assert_ne!(theirs_answer.0, StatusCode::OK, "{path} answered {}", theirs_answer.1);
        assert_eq!(theirs_answer, nowhere_answer, "{path} tells that the target exists");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mention_of_somebody_in_the_other_company_reaches_nobody() {
    let mut scene = scene().await;
    let (mut anna, _) = scene.first.member("Anna Nowak", "anna@example.com").await;

    scene.second.post("/api/issues/OTH-1/comments", json!({ "body": "@anna.nowak can you look?" })).await;
    assert_eq!(anna.get("/api/notifications").await, json!([]));

    scene.first.post("/api/issues/WEB-1/comments", json!({ "body": "@anna.nowak can you look?" })).await;
    assert_eq!(anna.get("/api/notifications").await.as_array().unwrap().len(), 1, "a mention in one's own company still arrives");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_taken_in_the_other_company_is_free_in_this_one() {
    let mut scene = scene().await;

    // Organization 1 is told that its own key is taken.
    let (status, body) = scene.first.send(Method::POST, "/api/projects", Some(json!({ "key": "WEB", "name": "Again" }))).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("The key WEB is already taken")));

    // Organization 2 gets a WEB of its own, which starts at WEB-1 and has nothing of the first one's.
    let (status, body) = scene.second.send(Method::POST, "/api/projects", Some(json!({ "key": "web", "name": "Ours" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let issue = scene.second.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Our own first issue" })).await;
    assert_eq!(issue["key"], "WEB-1");

    assert_eq!(scene.second.get("/api/issues/WEB-1").await["summary"], "Our own first issue");
    assert_eq!(scene.first.get("/api/issues/WEB-1").await["summary"], "Checkout fails");
    assert_eq!(scene.first.get("/api/projects/WEB").await["name"], "Web shop");
    assert_eq!(scene.second.get("/api/projects/WEB").await["name"], "Ours");

    let (status, body) = scene.second.send(Method::POST, "/api/projects", Some(json!({ "key": "WEB", "name": "Twice" }))).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("The key WEB is already taken")));
}
