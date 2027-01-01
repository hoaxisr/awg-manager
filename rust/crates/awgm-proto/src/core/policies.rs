//! Политики доступа роутера.

use super::*;
use crate::policies::{CreatePolicy, CreatedPolicy, DevicesSaid, DevicesSet, Policies, Policy, PolicyEdit, PolicyRev};

impl Core {
    /// Политики и подключения, которые можно поставить выходом; читаются в момент запроса.
    pub async fn policies(&self) -> Result<Policies, CoreError> {
        self.json(Method::GET, "/policies", None::<&()>).await
    }

    pub async fn create_policy(&self, body: &CreatePolicy) -> Result<CreatedPolicy, CoreError> {
        self.json(Method::POST, "/policies", Some(body)).await
    }

    pub async fn edit_policy(&self, name: &str, body: &PolicyEdit) -> Result<Policy, CoreError> {
        self.json(Method::PUT, &format!("/policies/{}", path_arg(name)?), Some(body)).await
    }

    pub async fn delete_policy(&self, name: &str, body: &PolicyRev) -> Result<(), CoreError> {
        self.call(Method::DELETE, &format!("/policies/{}", path_arg(name)?), Some(body)).await.map(drop)
    }

    pub async fn set_policy_devices(&self, body: &DevicesSet) -> Result<DevicesSaid, CoreError> {
        self.json(Method::PUT, "/policies/devices", Some(body)).await
    }
}
