mod support;

use support::contracts::contract_drivers;
use support::{fixture_groups, load_fixture};

#[test]
fn contracts_fixtures_pass() -> Result<(), String> {
    let fixture = load_fixture("contracts")?;
    let groups = fixture_groups(&fixture)?;
    let drivers = contract_drivers();

    for (group_name, driver) in drivers {
        let value = groups
            .get(group_name)
            .ok_or_else(|| format!("missing fixture group {group_name}"))?;
        let items = value
            .as_array()
            .ok_or_else(|| format!("{group_name} must be array"))?;
        for item in items {
            driver(item).map_err(|err| format!("{group_name}: {err}"))?;
        }
    }
    Ok(())
}
