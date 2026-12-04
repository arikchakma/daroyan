use chrono::{DateTime, Utc};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DbErr, EntityTrait, QueryFilter,
    QueryOrder, TransactionTrait,
};

use crate::db::Database;
use crate::db::entities::uptime_checks::{ActiveModel, Column, Entity, Model};
use crate::db::entities::{alert_mutes, alerts, uptime_outages};
use crate::db::ids::UptimeCheckId;

pub struct UptimeCheckFields {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub method: String,
    pub expected_status: Option<i32>,
    pub body_contains: Option<String>,
    pub timeout_secs: i32,
    pub interval_secs: i32,
    pub paused: bool,
    pub failure_threshold: i32,
    pub success_threshold: i32,
    pub retry_interval_secs: i32,
    pub request_body: Option<String>,
    pub secrets: Option<String>,
    pub body_excludes: Option<String>,
    pub json_path: Option<String>,
    pub json_op: Option<String>,
    pub json_value: Option<String>,
    pub dns_record: Option<String>,
    pub dns_resolver: Option<String>,
    pub follow_redirects: bool,
    pub accept_invalid_certs: bool,
}

impl Database {
    pub async fn create_uptime_check(
        &self,
        id: String,
        fields: UptimeCheckFields,
    ) -> Result<Model, DbErr> {
        let now = Utc::now();
        to_active_model(id, fields, Set(now)).insert(&self.conn).await
    }

    pub async fn list_uptime_checks(&self) -> Result<Vec<Model>, DbErr> {
        Entity::find()
            .order_by_asc(Column::CreatedAt)
            .order_by_asc(Column::Id)
            .all(&self.conn)
            .await
    }

    pub async fn find_uptime_check(
        &self,
        id: &UptimeCheckId,
    ) -> Result<Option<Model>, DbErr> {
        Entity::find_by_id(id.as_str()).one(&self.conn).await
    }

    pub async fn update_uptime_check(
        &self,
        id: &UptimeCheckId,
        fields: UptimeCheckFields,
    ) -> Result<Model, DbErr> {
        to_active_model(id.to_string(), fields, sea_orm::ActiveValue::NotSet)
            .update(&self.conn)
            .await
    }

    pub async fn set_domain_expiry(
        &self,
        ids: Vec<String>,
        expires_at: Option<DateTime<Utc>>,
        checked_at: DateTime<Utc>,
    ) -> Result<(), DbErr> {
        Entity::update_many()
            .col_expr(Column::DomainExpiresAt, Expr::value(expires_at))
            .col_expr(Column::DomainCheckedAt, Expr::value(Some(checked_at)))
            .filter(Column::Id.is_in(ids))
            .exec(&self.conn)
            .await
            .map(|_| ())
    }

    pub async fn clear_domain_expiry(&self, id: &UptimeCheckId) -> Result<(), DbErr> {
        ActiveModel {
            id: Set(id.to_string()),
            domain_expires_at: Set(None),
            domain_checked_at: Set(None),
            ..Default::default()
        }
        .update(&self.conn)
        .await
        .map(|_| ())
    }

    pub async fn delete_uptime_check(&self, id: &UptimeCheckId) -> Result<bool, DbErr> {
        let txn = self.conn.begin().await?;
        uptime_outages::Entity::delete_many()
            .filter(uptime_outages::Column::CheckId.eq(id.as_str()))
            .exec(&txn)
            .await?;
        alerts::Entity::delete_many()
            .filter(alerts::Column::CheckId.eq(id.as_str()))
            .exec(&txn)
            .await?;
        alert_mutes::Entity::delete_many()
            .filter(alert_mutes::Column::CheckId.eq(id.as_str()))
            .exec(&txn)
            .await?;
        let deleted = Entity::delete_by_id(id.as_str()).exec(&txn).await?;
        txn.commit().await?;
        Ok(deleted.rows_affected > 0)
    }
}

fn to_active_model(
    id: String,
    fields: UptimeCheckFields,
    created_at: sea_orm::ActiveValue<DateTime<Utc>>,
) -> ActiveModel {
    ActiveModel {
        id: Set(id),
        name: Set(fields.name),
        kind: Set(fields.kind),
        target: Set(fields.target),
        method: Set(fields.method),
        expected_status: Set(fields.expected_status),
        body_contains: Set(fields.body_contains),
        timeout_secs: Set(fields.timeout_secs),
        interval_secs: Set(fields.interval_secs),
        paused: Set(fields.paused),
        failure_threshold: Set(fields.failure_threshold),
        success_threshold: Set(fields.success_threshold),
        retry_interval_secs: Set(fields.retry_interval_secs),
        request_body: Set(fields.request_body),
        secrets: Set(fields.secrets),
        body_excludes: Set(fields.body_excludes),
        json_path: Set(fields.json_path),
        json_op: Set(fields.json_op),
        json_value: Set(fields.json_value),
        dns_record: Set(fields.dns_record),
        dns_resolver: Set(fields.dns_resolver),
        follow_redirects: Set(fields.follow_redirects),
        accept_invalid_certs: Set(fields.accept_invalid_certs),
        domain_expires_at: sea_orm::ActiveValue::NotSet,
        domain_checked_at: sea_orm::ActiveValue::NotSet,
        created_at,
        updated_at: Set(Utc::now()),
    }
}
