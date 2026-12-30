//! Prints Explorer's desktop windows before and after `0x052C`, and where we would attach.

use runout_desktop::{explore, tree, win};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    win::use_physical_pixels()?;
    println!("Monitors: {:?}", win::monitors());

    let before = explore::read_desktop();
    println!("--- before 0x052C\n{before}{}", describe_plan(&before));

    explore::request_worker()?;
    // Explorer builds the layer after answering the message.
    std::thread::sleep(std::time::Duration::from_millis(300));

    let after = explore::read_desktop();
    println!("--- after 0x052C\n{after}{}", describe_plan(&after));
    Ok(())
}

fn describe_plan(desktop: &tree::Desktop) -> String {
    match tree::plan(desktop) {
        Ok(plan) => format!(
            "plan: {:?}, parent {}, below {}\n",
            plan.layout,
            plan.parent,
            plan.insert_after
                .map_or("nothing (top)".into(), |id| id.to_string())
        ),
        Err(error) => format!("plan: none, {error}\n"),
    }
}
