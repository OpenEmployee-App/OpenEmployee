use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Portal {
    Axero,
    Drupal,
    Guru,
    LumApps,
}
use Portal::*;

const DRUPAL_FIELDS: &str = "fields%5Bnode--article%5D=title%2Cbody%2Cstatus%2Cchanged";

impl Portal {
    pub(super) fn provider(self) -> &'static str {
        match self {
            Axero => "axero",
            Drupal => "drupal",
            Guru => "guru",
            LumApps => "lumapps",
        }
    }
    pub(super) fn scope(self) -> &'static str {
        match self {
            Axero | Guru => "42",
            Drupal => "article",
            LumApps => "42|fr",
        }
    }

    pub(super) fn row(self, n: usize, title: &str, body: &str) -> Value {
        let id = n.to_string();
        match self {
            Axero => json!({"ContentID":n,"SpaceID":42,"EntityType":9,"StatusID":1,
                "ContentTitle":title,"ContentBody":body,"DateUpdated":STAMP}),
            Drupal => {
                json!({"id":id,"type":"node--article","attributes":{"status":true,"title":title,"body":{"processed":body},"changed":STAMP}})
            }
            Guru => {
                json!({"id":id,"type":"card","boards":[{"id":"42"}],"archived":false,"shareStatus":"TEAM","preferredPhrase":title,"content":body,"lastModified":STAMP})
            }
            LumApps => {
                json!({"uid":id,"instance":"42","status":"LIVE","updatedAt":STAMP,"title":{"fr":title,"en":"Other"},"template":{"widgets":[{"text":{"fr":body,"en":"Ignored"}}]}})
            }
        }
    }

    pub(super) fn page(self, index: usize, count: usize, rows: Vec<Value>) -> Exchange {
        let more = index == 0;
        match self {
            Axero => reply(
                format!(
                    "/content/list?EntityType=9&SortColumn=DateUpdated&SortOrder=1&StartPage={}&PageLength=25&WithComments=false&LogView=false&SpaceID=42",
                    index + 1
                ),
                json!({"ResponseData":rows,"TotalRecords":count}),
            ),
            Drupal => {
                let mut data = json!({"data":rows});
                if more {
                    data["links"] =
                        json!({"next":{"href":"{origin}/node/article?page%5Boffset%5D=25"}});
                }
                reply(
                    format!(
                        "/node/article?filter%5Bstatus%5D=1&page%5Blimit%5D=25&page%5Boffset%5D={}&{DRUPAL_FIELDS}",
                        index * 25
                    ),
                    data,
                )
            }
            Guru => {
                let mut call = reply(
                    format!(
                        "/folders/42/items?cardDetail=FULL{}",
                        if more { "" } else { "&token=A%2B%2F1" }
                    ),
                    json!(rows),
                );
                if more {
                    call.link = Some(
                        "<{origin}/folders/42/items?token=A%2B%2F1>; rel=\"next-page\"".into(),
                    );
                }
                call
            }
            LumApps => {
                let mut body = json!({"status":["LIVE"],"maxResults":25,"sortOrder":["-updatedAt"],
                    "fields":"items(uid,instance,status,title,template,properties,updatedAt,link),cursor,more","instanceId":["42"],"lang":["fr"]});
                if !more {
                    body["cursor"] = "A+/1".into();
                }
                let mut call = reply(
                    "/content/list",
                    json!({"items":rows,"more":more,"cursor":"A+/1"}),
                );
                call.request = Some(body);
                call
            }
        }
    }

    pub(super) fn read(self, n: usize, row: Value) -> Exchange {
        match self {
            Axero => reply(
                format!("/content/{n}?LogView=false"),
                json!({"ResponseData":row}),
            ),
            Drupal => reply(
                format!("/node/article/{n}?{DRUPAL_FIELDS}"),
                json!({"data":row}),
            ),
            Guru => reply(format!("/cards/{n}"), row),
            LumApps => reply(format!("/content/get?uid={n}&lang=fr"), row),
        }
    }

    pub(super) fn probe(self, n: usize, departed: bool) -> Vec<Exchange> {
        let mut row = self.row(n, "Title", "Never index this");
        match self {
            Axero => {
                if departed {
                    row["SpaceID"] = 44.into();
                }
            }
            Drupal => {
                return vec![reply(
                    format!("/node/article/{n}?fields%5Bnode--article%5D=status%2Cchanged"),
                    json!({"data":{"id":n.to_string(),"type":"node--article","attributes":{"changed":STAMP,"status":!departed}}}),
                )];
            }
            Guru => {
                if departed {
                    row["boards"] = json!([{"id":"44"}]);
                    return vec![self.read(n, row), reply("/folders/42", json!({"id":"42"}))];
                }
            }
            LumApps => {
                if departed {
                    row["status"] = "ARCHIVED".into();
                }
            }
        }
        vec![self.read(n, row)]
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn axero_checks_the_visible_space_of_an_omitted_article(pool: sqlx::PgPool) {
    exercise(pool, Publication(Axero)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn drupal_withdraws_an_unpublished_article_by_bundle_and_id(pool: sqlx::PgPool) {
    exercise(pool, Publication(Drupal)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn guru_checks_the_original_folder_after_a_card_move(pool: sqlx::PgPool) {
    exercise(pool, Publication(Guru)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lumapps_checks_the_original_locale_on_an_archived_article(pool: sqlx::PgPool) {
    exercise(pool, Publication(LumApps)).await;
}
