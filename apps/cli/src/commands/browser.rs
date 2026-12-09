use anyhow::Result;

#[cfg(feature = "login")]
pub fn run(as_json: bool) -> Result<()> {
    let browsers = meituan_login::detect_browsers();
    if as_json {
        let paths: Vec<String> = browsers.iter().map(|p| p.display().to_string()).collect();
        println!("{}", serde_json::to_string_pretty(&paths)?);
    } else if browsers.is_empty() {
        println!("No local Edge or Chrome installation detected.");
    } else {
        for b in browsers {
            println!("{}", b.display());
        }
    }
    Ok(())
}

#[cfg(not(feature = "login"))]
pub fn run(as_json: bool) -> Result<()> {
    if as_json {
        println!("[]");
    } else {
        println!("Built without the 'login' feature (browser detection disabled).");
    }
    Ok(())
}
