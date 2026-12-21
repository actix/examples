use actix_web::{
    App, HttpResponse, HttpServer, error, get,
    web::{Json, Path, ThinData},
};
use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};

#[reylo::sql("SELECT id, name, nickname FROM users WHERE id = :id")]
mod find_user {}

#[get("/users/{id}")]
async fn get_user(
    ThinData(pool): ThinData<SqlitePool>,
    id: Path<i64>,
) -> actix_web::Result<Option<Json<find_user::Row>>> {
    let id = id.into_inner();
    let user = find_user::Query { id }.run(&pool).await.map_err(|err| {
        error::InternalError::from_response(err, HttpResponse::InternalServerError().finish())
    })?;

    Ok(user.map(Json))
}

async fn create_pool() -> sqlx::Result<SqlitePool> {
    SqlitePoolOptions::new()
        .max_connections(1)
        // The in-memory database disappears when its connection closes.
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::raw_sql(include_str!("../users.sql"))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect("sqlite::memory:?cache=private")
        .await
}

#[tokio::main(flavor = "local")]
async fn main() -> std::io::Result<()> {
    let pool = create_pool().await.map_err(std::io::Error::other)?;

    HttpServer::new(move || {
        App::new()
            .app_data(ThinData(pool.clone()))
            .service(get_user)
    })
    .bind(("127.0.0.1", 18080))?
    .run()
    .await
}

#[cfg(test)]
mod tests {
    use actix_web::{http::StatusCode, test};
    use serde_json::json;

    use super::*;

    #[actix_web::test]
    async fn user_lookup() {
        let pool = create_pool().await.unwrap();
        let app = test::init_service(App::new().app_data(ThinData(pool)).service(get_user)).await;

        for (uri, expected) in [
            (
                "/users/1",
                json!({"id": 1, "name": "Alex", "nickname": null}),
            ),
            (
                "/users/2",
                json!({"id": 2, "name": "Sam", "nickname": "Sammy"}),
            ),
        ] {
            let req = test::TestRequest::get().uri(uri).to_request();
            let res = test::call_service(&app, req).await;
            assert_eq!(res.status(), StatusCode::OK);
            let body: serde_json::Value = test::read_body_json(res).await;
            assert_eq!(body, expected);
        }

        let req = test::TestRequest::get().uri("/users/3").to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
