//! A short, serialized reservation prevents concurrent quota oversubscription.
//! No connection or transaction is held while the browser sends the body.
use crate::error::{AppError, Result};
use crate::modules::memory::source::SourceEpochs;
use crate::modules::platform::lifecycle::RuntimeTasks;
use sea_orm::{
    ConnectionTrait, DatabaseBackend::Postgres, DatabaseConnection, Statement, TransactionTrait,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

pub async fn sweep(db: &DatabaseConnection) -> anyhow::Result<()> {
    db.execute_unprepared(
        "DELETE FROM media_reservations WHERE expires_at<=clock_timestamp();
        DELETE FROM web_media WHERE expires_at<=clock_timestamp()",
    )
    .await?;
    Ok(())
}

pub(crate) struct Reservation {
    db: DatabaseConnection,
    tasks: Arc<RuntimeTasks>,
    id: Uuid,
    owner: Uuid,
    session: Uuid,
    epochs: SourceEpochs,
    armed: bool,
}

impl Reservation {
    pub(crate) async fn reserve(
        db: &DatabaseConnection,
        tasks: Arc<RuntimeTasks>,
        owner: Uuid,
        session: Uuid,
        epochs: SourceEpochs,
        size: usize,
    ) -> Result<Self> {
        let id = Uuid::new_v4();
        let tx = db.begin().await.map_err(AppError::Database)?;
        tx.execute_unprepared("SELECT pg_advisory_xact_lock(1095518544,2)")
            .await
            .map_err(AppError::Database)?;
        let reserved=tx.execute(Statement::from_sql_and_values(Postgres,
            "WITH budget AS (
                SELECT owner_id,size,true AS uploading FROM media_reservations WHERE expires_at>clock_timestamp()
                UNION ALL
                SELECT owner_id,octet_length(bytes),false FROM web_media WHERE expires_at>clock_timestamp())
             INSERT INTO media_reservations(id,owner_id,session_id,size)
             SELECT $1,$2,$3,$4 FROM budget
             HAVING count(*) FILTER (WHERE uploading)<8
                AND count(*) FILTER (WHERE uploading AND owner_id=$2)<2
                AND count(*) FILTER (WHERE owner_id=$2)<64
                AND COALESCE(sum(size) FILTER (WHERE owner_id=$2),0)+$4::integer<=25165824
                AND COALESCE(sum(size),0)+$4::integer<=268435456",
            [id.into(),owner.into(),session.into(),(size as i32).into()])).await.map_err(AppError::Database)?;
        if reserved.rows_affected() != 1 {
            return Err(AppError::RateLimited);
        }
        let reservation = Self {
            db: db.clone(),
            tasks,
            id,
            owner,
            session,
            epochs,
            armed: true,
        };
        tx.commit().await.map_err(AppError::Database)?;
        Ok(reservation)
    }

    pub(crate) async fn check(&self) -> Result<()> {
        let found=self.db.query_one(Statement::from_sql_and_values(Postgres,
            "SELECT 1 FROM media_reservations b
             JOIN chat_sessions s ON s.id=b.session_id AND s.creator_id=b.owner_id::text AND s.channel_id='web'
             JOIN users u ON u.id=b.owner_id AND u.status='active'
             JOIN memory_privacy_state p ON p.user_id=u.id AND p.privacy_epoch=$2
             JOIN relationship_authority r ON r.owner_id=u.id AND r.relationship_epoch=$3
             WHERE b.id=$1 AND b.expires_at>clock_timestamp()",
            [self.id.into(),self.epochs.privacy_epoch.into(),self.epochs.relationship_epoch.into()])).await.map_err(AppError::Database)?;
        found.ok_or(AppError::Forbidden)?;
        Ok(())
    }

    pub(crate) async fn publish(
        &mut self,
        mime: &str,
        bytes: Vec<u8>,
        metadata: serde_json::Value,
        target: &str,
        preview_only: bool,
        history: bool,
    ) -> Result<Uuid> {
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let tx = self.db.begin().await.map_err(AppError::Database)?;
        let inserted=tx.execute(Statement::from_sql_and_values(Postgres,
            "INSERT INTO web_media(media_id,owner_id,session_id,privacy_epoch,relationship_epoch,
                deployment,preview_only,allow_history,mime_type,metadata,digest,bytes)
             SELECT b.id,b.owner_id,b.session_id,p.privacy_epoch,r.relationship_epoch,$6,$7,$8,$9,$10,$11,$12
             FROM media_reservations b
             JOIN chat_sessions s ON s.id=b.session_id AND s.creator_id=b.owner_id::text AND s.channel_id='web'
             JOIN users u ON u.id=b.owner_id AND u.status='active'
             JOIN memory_privacy_state p ON p.user_id=u.id AND p.privacy_epoch=$4
             JOIN relationship_authority r ON r.owner_id=u.id AND r.relationship_epoch=$5
             WHERE b.id=$1 AND b.owner_id=$2 AND b.session_id=$3 AND b.size=octet_length($12::bytea)
               AND b.expires_at>clock_timestamp() FOR SHARE OF s,u,p,r,b",
            [self.id.into(),self.owner.into(),self.session.into(),self.epochs.privacy_epoch.into(),
             self.epochs.relationship_epoch.into(),target.into(),preview_only.into(),history.into(),mime.into(),
             metadata.into(),digest.into(),bytes.into()])).await
            .map_err(|_|AppError::Internal(anyhow::anyhow!("media publication failed")))?;
        if inserted.rows_affected() != 1 {
            return Err(AppError::Forbidden);
        }
        release(&tx, self.id).await.map_err(AppError::Database)?;
        tx.commit().await.map_err(AppError::Database)?;
        self.armed = false;
        Ok(self.id)
    }

    pub(crate) async fn cancel(&mut self) {
        if self.armed && release(&self.db, self.id).await.is_ok() {
            self.armed = false
        }
    }
}

async fn release(db: &impl ConnectionTrait, id: Uuid) -> std::result::Result<(), sea_orm::DbErr> {
    db.execute(Statement::from_sql_and_values(
        Postgres,
        "DELETE FROM media_reservations WHERE id=$1",
        [id.into()],
    ))
    .await?;
    Ok(())
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.armed {
            let db = self.db.clone();
            let id = self.id;
            // A disconnect drops the HTTP future. Expiry also covers a process crash.
            let _ = self.tasks.try_spawn("media reservation", async move {
                release(&db, id).await?;
                Ok(())
            });
        }
    }
}
