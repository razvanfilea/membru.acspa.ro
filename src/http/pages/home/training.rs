use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail, bail};
use crate::http::pages::AuthSession;
use crate::http::pages::home::panels::clamp_date;
use crate::http::response::hx_notify;
use crate::model::day_structure::DayStructure;
use crate::model::location::Location;
use crate::model::user::User;
use crate::reservation::is_cancellable_at;
use crate::utils::date_formats::IsoDate;
use crate::utils::local_time;
use axum::extract::{Query, State};
use axum::routing::{delete, post};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::{SqlitePool, query, query_scalar};
use time::{Date, OffsetDateTime};
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/training", post(create_training))
        .route("/training", delete(delete_training))
}

#[derive(Deserialize)]
struct TrainingQuery {
    selected_date: IsoDate,
    hour: u8,
}

async fn create_training(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Form(form): Form<TrainingQuery>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    block_hour(
        &state.write_pool,
        &state.location,
        local_time(),
        &user,
        *form.selected_date,
        form.hour,
    )
    .await?;

    let _ = state.reservation_notifier.send(());
    hx_notify("Ora a fost blocată pentru antrenament")
}

async fn delete_training(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Query(query): Query<TrainingQuery>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    unblock_hour(
        &state.write_pool,
        &state.location,
        local_time(),
        &user,
        *query.selected_date,
        query.hour,
    )
    .await?;

    let _ = state.reservation_notifier.send(());
    hx_notify("Antrenamentul a fost anulat")
}

async fn block_hour(
    pool: &SqlitePool,
    location: &Location,
    now: OffsetDateTime,
    user: &User,
    date: Date,
    hour: u8,
) -> HttpResult<()> {
    if !user.is_active || !user.can_block_hours {
        return Err(bail("Nu ai dreptul să blochezi ore"));
    }
    if clamp_date(date, now.date()) != date {
        return Err(bail("Data selectată nu este disponibilă"));
    }

    let mut tx = pool.begin().await?;
    let structure = DayStructure::fetch_or_default(tx.as_mut(), date, location).await?;
    let slot = structure
        .slot_at(hour)
        .or_bail("Ora selectată nu mai este disponibilă")?;

    if slot.is_tournament() {
        return Err(bail("Nu poți bloca ora unui turneu"));
    }
    if !is_cancellable_at(date, hour, Some(slot.start_minute()), now) {
        return Err(bail("Nu poți bloca o oră care a început deja"));
    }

    let is_restricted = query_scalar!(
        "select exists(select 1 from restrictions where date = $1 and location = $2 and (hour = $3 or hour is null))",
        date,
        location.id,
        hour
    )
    .fetch_one(tx.as_mut())
    .await?;
    if is_restricted != 0 {
        return Err(bail("Ora este deja blocată"));
    }

    let has_reservations = query_scalar!(
        "select exists(select 1 from reservations where date = $1 and location = $2 and hour = $3 and cancelled = false)",
        date,
        location.id,
        hour
    )
    .fetch_one(tx.as_mut())
    .await?;
    if has_reservations != 0 {
        return Err(bail(
            "Ora are deja rezervări, contactează un Fondator pentru a o bloca",
        ));
    }

    let message = format!("Antrenament – {}", user.display_name());
    query!(
        "insert into restrictions (date, hour, location, message, trainer_id) values ($1, $2, $3, $4, $5)",
        date,
        hour,
        location.id,
        message,
        user.id
    )
    .execute(tx.as_mut())
    .await?;
    tx.commit().await?;

    info!("Trainer {} blocked {date} hour {hour}", user.id);
    Ok(())
}

/// Trainers can only remove their own trainings, before they start. Admins can remove any.
async fn unblock_hour(
    pool: &SqlitePool,
    location: &Location,
    now: OffsetDateTime,
    user: &User,
    date: Date,
    hour: u8,
) -> HttpResult<()> {
    let is_admin = user.admin_panel_access;

    if !user.is_active {
        return Err(bail("Contul tău este inactiv"));
    }
    if date < now.date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

    let mut tx = pool.begin().await?;
    let start_minute = DayStructure::fetch_or_default(tx.as_mut(), date, location)
        .await?
        .slot_at(hour)
        .map(|slot| slot.start_minute());
    if !is_admin && !is_cancellable_at(date, hour, start_minute, now) {
        return Err(bail("Antrenamentele începute nu mai pot fi anulate"));
    }

    let deleted = query!(
        "delete from restrictions where date = $1 and hour = $2 and location = $3
         and trainer_id is not null and ($4 or trainer_id = $5)",
        date,
        hour,
        location.id,
        is_admin,
        user.id
    )
    .execute(tx.as_mut())
    .await?
    .rows_affected();
    if deleted == 0 {
        return Err(bail("Antrenamentul nu a fost găsit"));
    }
    tx.commit().await?;

    info!(
        "User {} removed the training on {date} hour {hour}",
        user.id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reservation::{ReservationError, create_reservation};
    use sqlx::query_as;
    use time::macros::{date, datetime};

    const NOW: OffsetDateTime = datetime!(2024-07-11 17:00 UTC);
    const DAY: Date = date!(2024 - 07 - 12);

    struct Setup {
        location: Location,
        trainer: User,
        other_trainer: User,
        member: User,
        admin: User,
    }

    async fn setup(pool: &SqlitePool) -> sqlx::Result<Setup> {
        sqlx::raw_sql(
            "insert into user_roles (id, name, reservations, guest_reservations, admin_panel_access, can_block_hours)
             values (100, 'T', 1, 1, false, true), (101, 'M', 1, 1, false, false), (102, 'A', 1, 1, true, false);
             insert into users (id, email, name, password_hash, role_id, birthday, member_since) values
             (1000, 'trainer@test.com', 'Ion', '', 100, '2000-01-01', '2000-01-01'),
             (2000, 'other@test.com', 'Dan', '', 100, '2000-01-01', '2000-01-01'),
             (3000, 'member@test.com', 'Ana', '', 101, '2000-01-01', '2000-01-01'),
             (4000, 'admin@test.com', 'Eva', '', 102, '2000-01-01', '2000-01-01');
             insert into locations (name, slot_capacity, slots_start_hour, slot_duration, slots_per_day)
             values ('test_location', 8, 18, 2, 2);",
        )
        .execute(pool)
        .await?;

        let user = async |email| User::fetch_by_email(pool, email).await.map(Option::unwrap);
        Ok(Setup {
            location: query_as!(
                Location,
                "select * from locations where name = 'test_location'"
            )
            .fetch_one(pool)
            .await?,
            trainer: user("trainer@test.com").await?,
            other_trainer: user("other@test.com").await?,
            member: user("member@test.com").await?,
            admin: user("admin@test.com").await?,
        })
    }

    #[sqlx::test]
    async fn training_blocks_reservations_until_removed(pool: SqlitePool) -> sqlx::Result<()> {
        let s = setup(&pool).await?;
        let reserve = || create_reservation(&pool, &s.location, NOW, &s.member, DAY, 18, None);
        let block = |user| block_hour(&pool, &s.location, NOW, user, DAY, 18);
        let unblock = |user| unblock_hour(&pool, &s.location, NOW, user, DAY, 18);

        assert!(block(&s.member).await.is_err());
        assert!(block(&s.trainer).await.is_ok());
        assert!(block(&s.other_trainer).await.is_err());
        assert_eq!(
            reserve().await,
            Err(ReservationError::Restriction("Antrenament – Ion".into()))
        );

        assert!(unblock(&s.member).await.is_err());
        assert!(unblock(&s.other_trainer).await.is_err());
        assert!(unblock(&s.trainer).await.is_ok());
        assert!(reserve().await.is_ok());

        // The hour has a reservation now
        assert!(block(&s.trainer).await.is_err());
        Ok(())
    }

    #[sqlx::test]
    async fn only_upcoming_regular_hours_can_be_blocked(pool: SqlitePool) -> sqlx::Result<()> {
        let s = setup(&pool).await?;
        sqlx::query(
            "insert into alternative_days (date, type, slots_start_hour, slot_duration, slots_per_day)
             values ('2024-07-15', 'turneu', 18, 2, 1)",
        )
        .execute(&pool)
        .await?;
        let block = |now, date, hour| block_hour(&pool, &s.location, now, &s.trainer, date, hour);
        let started = datetime!(2024-07-11 18:00 UTC);

        assert!(block(NOW, date!(2024 - 07 - 10), 18).await.is_err());
        assert!(block(NOW, date!(2024 - 07 - 26), 18).await.is_err());
        assert!(block(NOW, DAY, 19).await.is_err());
        assert!(block(NOW, date!(2024 - 07 - 15), 18).await.is_err());
        assert!(block(started, date!(2024 - 07 - 11), 18).await.is_err());
        assert!(block(NOW, date!(2024 - 07 - 15), 20).await.is_ok());
        assert!(block(NOW, date!(2024 - 07 - 11), 18).await.is_ok());

        let unblock =
            |user| unblock_hour(&pool, &s.location, started, user, date!(2024 - 07 - 11), 18);
        assert!(unblock(&s.trainer).await.is_err());
        assert!(unblock(&s.admin).await.is_ok());
        Ok(())
    }

    #[sqlx::test]
    async fn admin_restrictions_are_not_trainings(pool: SqlitePool) -> sqlx::Result<()> {
        let s = setup(&pool).await?;
        sqlx::query("insert into restrictions (date, hour, location, message) values ($1, 18, $2, 'x'), ($1, null, $2, 'y')")
            .bind(DAY)
            .bind(s.location.id)
            .execute(&pool)
            .await?;

        for user in [&s.trainer, &s.admin] {
            let result = unblock_hour(&pool, &s.location, NOW, user, DAY, 18).await;
            assert!(result.is_err());
        }
        // The whole day is blocked
        let result = block_hour(&pool, &s.location, NOW, &s.trainer, DAY, 20).await;
        assert!(result.is_err());
        Ok(())
    }

    #[sqlx::test]
    async fn deleting_a_trainer_removes_their_name(pool: SqlitePool) -> sqlx::Result<()> {
        let s = setup(&pool).await?;
        sqlx::query(
            "insert into restrictions (date, hour, location, message, trainer_id) values
             ('2024-07-12', 18, $1, 'Antrenament – Ion', 1000),
             ('9999-01-01', 18, $1, 'Antrenament – Ion', 1000)",
        )
        .bind(s.location.id)
        .execute(&pool)
        .await?;
        sqlx::query("update users set is_deleted = true where id = 1000")
            .execute(&pool)
            .await?;

        let messages: Vec<String> = sqlx::query_scalar("select message from restrictions")
            .fetch_all(&pool)
            .await?;
        assert_eq!(messages, ["Antrenament"]);
        Ok(())
    }
}
