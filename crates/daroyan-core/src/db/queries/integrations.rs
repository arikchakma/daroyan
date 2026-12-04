use chrono::Utc;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, DbErr, EntityTrait, QueryOrder, TransactionTrait,
};
use serde_json::{Value, json};

use crate::db::Database;
use crate::db::entities::integrations::{ActiveModel, Column, Entity, Model};
use crate::db::ids::IntegrationId;
use crate::secrets::{has_secret_key, open, seal};

const SEALED: &str = "sealed";

fn seal_config(config: Value) -> Value {
    if !has_secret_key() || config.get(SEALED).is_some() {
        return config;
    }
    match seal(&config.to_string()) {
        Ok(sealed) => json!({ SEALED: sealed }),
        Err(_) => config,
    }
}

fn open_config(mut integration: Model) -> Model {
    let Some(sealed) = integration.config.get(SEALED).and_then(Value::as_str) else {
        return integration;
    };
    match open(sealed) {
        Ok(text) => {
            integration.config = serde_json::from_str(&text).unwrap_or(Value::Null);
        }
        Err(error) => {
            tracing::warn!(integration_id = %integration.id, error = %error, "open an integration config");
        }
    }
    integration
}

pub struct NewIntegration {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub config: Value,
}

pub struct IntegrationChanges {
    pub name: Option<String>,
    pub kind_and_config: Option<(String, Value)>,
}

impl Database {
    pub async fn create_integration(
        &self,
        integration: NewIntegration,
    ) -> Result<Model, DbErr> {
        let now = Utc::now();
        ActiveModel {
            id: Set(integration.id),
            name: Set(integration.name),
            kind: Set(integration.kind),
            config: Set(seal_config(integration.config)),
            last_status: Set(None),
            last_error: Set(None),
            last_sent_at: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&self.conn)
        .await
        .map(open_config)
    }

    pub async fn list_integrations(&self) -> Result<Vec<Model>, DbErr> {
        let integrations = Entity::find()
            .order_by_asc(Column::CreatedAt)
            .order_by_asc(Column::Id)
            .all(&self.conn)
            .await?;
        Ok(integrations.into_iter().map(open_config).collect())
    }

    pub async fn seal_integrations(&self) -> Result<usize, DbErr> {
        if !has_secret_key() {
            return Ok(0);
        }
        let plain: Vec<Model> = Entity::find()
            .all(&self.conn)
            .await?
            .into_iter()
            .filter(|integration| integration.config.get(SEALED).is_none())
            .collect();
        let txn = self.conn.begin().await?;
        for integration in &plain {
            ActiveModel {
                id: Set(integration.id.clone()),
                config: Set(seal_config(integration.config.clone())),
                ..Default::default()
            }
            .update(&txn)
            .await?;
        }
        txn.commit().await?;
        Ok(plain.len())
    }

    pub async fn find_integration(
        &self,
        id: &IntegrationId,
    ) -> Result<Option<Model>, DbErr> {
        Ok(Entity::find_by_id(id.as_str())
            .one(&self.conn)
            .await?
            .map(open_config))
    }

    pub async fn update_integration(
        &self,
        id: &IntegrationId,
        changes: IntegrationChanges,
    ) -> Result<Model, DbErr> {
        let mut integration = ActiveModel {
            id: Set(id.to_string()),
            updated_at: Set(Utc::now()),
            ..Default::default()
        };
        if let Some(name) = changes.name {
            integration.name = Set(name);
        }
        if let Some((kind, config)) = changes.kind_and_config {
            integration.kind = Set(kind);
            integration.config = Set(seal_config(config));
        }
        integration.update(&self.conn).await.map(open_config)
    }

    pub async fn record_integration_delivery(
        &self,
        id: &IntegrationId,
        error: Option<String>,
    ) -> Result<(), DbErr> {
        let now = Utc::now();
        ActiveModel {
            id: Set(id.to_string()),
            last_status: Set(Some(
                if error.is_none() { "ok" } else { "failed" }.to_string(),
            )),
            last_error: Set(error),
            last_sent_at: Set(Some(now)),
            ..Default::default()
        }
        .update(&self.conn)
        .await
        .map(|_| ())
    }

    pub async fn delete_integration(&self, id: &IntegrationId) -> Result<bool, DbErr> {
        Ok(Entity::delete_by_id(id.as_str())
            .exec(&self.conn)
            .await?
            .rows_affected
            > 0)
    }
}
