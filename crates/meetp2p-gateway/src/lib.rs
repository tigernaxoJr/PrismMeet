pub mod policy;
pub mod proxy;

pub use policy::{GatewayPolicy, RegisteredResource, ResourceTarget};
pub use proxy::{GatewayError, ResourceGateway};
