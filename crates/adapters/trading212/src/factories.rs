// -------------------------------------------------------------------------------------------------
//  Copyright (C) 2015-2026 Nautech Systems Pty Ltd. All rights reserved.
//  https://nautechsystems.io
//
//  Licensed under the GNU Lesser General Public License Version 3.0 (the "License");
//  You may not use this file except in compliance with the License.
//  You may obtain a copy of the License at https://www.gnu.org/licenses/lgpl-3.0.en.html
//
//  Unless required by applicable law or agreed to in writing, software
//  distributed under the License is distributed on an "AS IS" BASIS,
//  WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
//  See the License for the specific language governing permissions and
//  limitations under the License.
// -------------------------------------------------------------------------------------------------

//! Factory for creating Trading 212 execution clients.

use std::{any::Any, cell::RefCell, rc::Rc};

use nautilus_common::{
    cache::CacheView,
    clients::ExecutionClient,
    clock::Clock,
    factories::{ClientConfig, ExecutionClientFactory},
};
use nautilus_live::ExecutionClientCore;
use nautilus_model::{
    enums::{AccountType, OmsType},
    identifiers::{ClientId, TraderId},
};

use crate::{
    common::consts::{TRADING212, TRADING212_VENUE},
    config::Trading212ExecutionClientConfig,
    execution::Trading212ExecutionClient,
};

impl ClientConfig for Trading212ExecutionClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Factory for creating Trading 212 execution clients.
#[derive(Clone, Debug)]
pub struct Trading212ExecutionClientFactory;

impl ExecutionClientFactory for Trading212ExecutionClientFactory {
    fn create(
        &self,
        trader_id: TraderId,
        name: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        _clock: Rc<RefCell<dyn Clock>>,
    ) -> anyhow::Result<Box<dyn ExecutionClient>> {
        let config = config
            .as_any()
            .downcast_ref::<Trading212ExecutionClientConfig>()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Invalid config type for Trading212ExecutionClientFactory. Expected \
                     Trading212ExecutionClientConfig, was {config:?}",
                )
            })?
            .clone();

        let core = ExecutionClientCore::new(
            trader_id,
            ClientId::from(name),
            *TRADING212_VENUE,
            OmsType::Netting,
            config.account_id,
            AccountType::Cash,
            None,
            cache,
        );

        Ok(Box::new(Trading212ExecutionClient::new(core, config)?))
    }

    fn name(&self) -> &'static str {
        TRADING212
    }

    fn config_type(&self) -> &'static str {
        "Trading212ExecutionClientConfig"
    }
}
