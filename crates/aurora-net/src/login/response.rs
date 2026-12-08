//! Shared interpretation of successful login responses, independent of transport.

use aurora_llsd::Llsd;
use glam::Vec3;
use std::net::Ipv4Addr;
use uuid::Uuid;

/// Structured refusal information; the native caller maps it to its UI errors.
pub struct Refusal {
    pub reason: String,
    pub message: String,
    pub message_id: String,
}

pub fn refusal(v: &Llsd) -> Refusal {
    Refusal {
        reason: v["reason"].as_str().to_owned(),
        message: v["message"].as_str().to_owned(),
        message_id: v["message_id"].as_str().to_owned(),
    }
}

/// Inspect synthetic XML-RPC only; do not return a response or its fields.
pub fn inspect_synthetic_login(
    bytes: &[u8],
    peer: std::net::SocketAddr,
    region_side: impl Fn(u32) -> u32,
    normalize_seed: impl Fn(&str) -> String,
) -> Result<bool, ()> {
    let value = aurora_llsd::xmlrpc::parse_response(bytes).map_err(|_| ())?;
    match value["login"].to_string_value().as_str() {
        "true" => {
            let response = parse_success(value, region_side, normalize_seed).map_err(|_| ())?;
            if std::net::SocketAddr::from((response.sim_ip, response.sim_port)) != peer {
                return Err(());
            }
            Ok(true)
        }
        "false" => {
            let _ = refusal(&value);
            Ok(false)
        }
        _ => Err(()),
    }
}

#[derive(Debug, Clone)]
pub struct LoginResponse {
    pub agent_id: Uuid,
    pub session_id: Uuid,
    pub secure_session_id: Uuid,
    pub first_name: String,
    pub last_name: String,
    pub sim_ip: Ipv4Addr,
    pub sim_port: u16,
    pub circuit_code: u32,
    pub region_x: u32,
    pub region_y: u32,
    pub region_size_x: u32,
    pub region_size_y: u32,
    pub seed_capability: String,
    pub look_at: Vec3,
    pub message: String,
    pub agent_appearance_service: String,
    pub inventory_root: Uuid,
    pub mfa_hash: Option<String>,
    pub raw: Llsd,
}

impl LoginResponse {
    pub fn region_handle(&self) -> u64 {
        ((self.region_x as u64) << 32) | self.region_y as u64
    }
}

/// Parse "[r0.1, r0.9, r0]" style vectors used by the login response.
pub fn parse_ll_vector(s: &str) -> Option<Vec3> {
    let cleaned: String = s.chars().filter(|c| !matches!(c, '[' | ']' | 'r' | ' ')).collect();
    let mut it = cleaned.split(',').map(|p| p.parse::<f32>().ok());
    Some(Vec3::new(it.next()??, it.next()??, it.next()??))
}

/// The caller supplies its existing region limit and URL normalization policy.
pub fn parse_success(
    v: Llsd,
    region_side: impl Fn(u32) -> u32,
    normalize_seed: impl Fn(&str) -> String,
) -> Result<LoginResponse, &'static str> {
    let uuid = |k: &str| v[k].as_uuid();
    let agent_id = uuid("agent_id");
    if agent_id.is_nil() {
        return Err("agent_id");
    }
    let sim_ip: Ipv4Addr = v["sim_ip"].as_str().parse().map_err(|_| "sim_ip")?;
    let sim_port = u16::try_from(v["sim_port"].as_i32()).map_err(|_| "sim_port")?;
    let inventory_root = v["inventory-root"][0]["folder_id"].as_uuid();
    let size = |k: &str| region_side(u32::try_from(v[k].as_i32()).unwrap_or(256));
    Ok(LoginResponse {
        agent_id,
        session_id: uuid("session_id"),
        secure_session_id: uuid("secure_session_id"),
        first_name: v["first_name"].as_str().trim_matches('"').to_owned(),
        last_name: v["last_name"].as_str().trim_matches('"').to_owned(),
        sim_ip,
        sim_port,
        circuit_code: v["circuit_code"].as_u32(),
        region_x: v["region_x"].as_u32(),
        region_y: v["region_y"].as_u32(),
        region_size_x: size("region_size_x"),
        region_size_y: size("region_size_y"),
        // LLViewerRegion::setSeedCapability passes the seed to CURLOPT_URL;
        // the native caller retains its libcurl-compatible normalization.
        seed_capability: normalize_seed(v["seed_capability"].as_str()),
        look_at: parse_ll_vector(v["look_at"].as_str()).unwrap_or(Vec3::X),
        message: v["message"].as_str().to_owned(),
        agent_appearance_service: v["agent_appearance_service"].as_str().to_owned(),
        inventory_root,
        mfa_hash: match v["mfa_hash"].as_str() {
            "" => None,
            s => Some(s.to_owned()),
        },
        raw: v,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_login_response_interpretation_checks_required_fields() {
        let value = aurora_llsd::xmlrpc::parse_response(
            b"<methodResponse><params><param><value><struct>\
            <member><name>agent_id</name><value><string>00000000-0000-0000-0000-000000000001</string></value></member>\
            <member><name>sim_ip</name><value><string>127.0.0.1</string></value></member>\
            <member><name>sim_port</name><value><int>1234</int></value></member>\
            </struct></value></param></params></methodResponse>",
        )
        .expect("synthetic response");
        let parsed = parse_success(value, |n| n.clamp(256, 4096), str::to_owned).expect("valid response");
        assert_eq!(parsed.sim_ip, Ipv4Addr::LOCALHOST);
        assert_eq!(parsed.sim_port, 1234);
        assert_eq!(parsed.region_size_x, 256);
        assert!(parse_success(Llsd::default(), |n| n, str::to_owned).is_err());
    }
}
