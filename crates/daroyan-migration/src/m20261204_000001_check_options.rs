use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{boolean, text_null, timestamp_null};

const TEXT_COLUMNS: [&str; 7] = [
    "request_body",
    "secrets",
    "body_excludes",
    "json_path",
    "json_op",
    "json_value",
    "dns_record",
];

const TIME_COLUMNS: [&str; 2] = ["domain_expires_at", "domain_checked_at"];

#[derive(DeriveMigrationName)]
pub struct Migration;

fn list_columns() -> Vec<ColumnDef> {
    let mut columns: Vec<ColumnDef> = TEXT_COLUMNS.into_iter().map(text_null).collect();
    columns.push(text_null("dns_resolver"));
    columns.push(boolean("follow_redirects").default(true).take());
    columns.push(boolean("accept_invalid_certs").default(false).take());
    columns.extend(TIME_COLUMNS.into_iter().map(timestamp_null));
    columns
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in list_columns() {
            manager
                .alter_table(
                    Table::alter().table("uptime_checks").add_column(column).to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in list_columns() {
            manager
                .alter_table(
                    Table::alter()
                        .table("uptime_checks")
                        .drop_column(column.get_column_name())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}
