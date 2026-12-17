//! Offline Ed25519 signing helper for ObserverDL resolver bundles.
//!
//! Usage:
//!   observerdl-bundle-signer pubkey --seed-hex <64 hex chars>
//!   observerdl-bundle-signer hash <file>
//!   observerdl-bundle-signer sign --seed-hex <hex> --input <manifest.json> --output <manifest.json.sig>

use std::process::ExitCode;

use observerdl_resolvers::{
    encode_signature_hex, parse_signing_key, sha256_hex, sign_manifest_bytes, verifying_key_hex,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    match command {
        "pubkey" => {
            let seed = flag_value(&args, "--seed-hex")?;
            let key = parse_signing_key(&seed).map_err(|e| e.to_string())?;
            println!("{}", verifying_key_hex(&key.verifying_key()));
            Ok(())
        }
        "hash" => {
            let path = positional(&args, 1)?;
            let bytes = std::fs::read(&path).map_err(|e| format!("read {path}: {e}"))?;
            println!("{}", sha256_hex(&bytes));
            Ok(())
        }
        "sign" => {
            let seed = flag_value(&args, "--seed-hex")?;
            let input = flag_value(&args, "--input")?;
            let output = flag_value(&args, "--output")?;
            let key = parse_signing_key(&seed).map_err(|e| e.to_string())?;
            let manifest_bytes =
                std::fs::read(&input).map_err(|e| format!("read {input}: {e}"))?;
            let signature = sign_manifest_bytes(&key, &manifest_bytes);
            // Write lowercase hex plus trailing newline so the asset is plain UTF-8 text.
            std::fs::write(&output, format!("{}\n", encode_signature_hex(&signature)))
                .map_err(|e| format!("write {output}: {e}"))?;
            println!(
                "signed {} ({} bytes) with public key {}",
                input,
                manifest_bytes.len(),
                verifying_key_hex(&key.verifying_key())
            );
            Ok(())
        }
        other => Err(format!("unknown command '{other}'\n{}", usage())),
    }
}

fn usage() -> String {
    "usage: observerdl-bundle-signer <pubkey --seed-hex HEX | hash FILE | sign --seed-hex HEX --input FILE --output FILE)>".to_string()
}

fn flag_value(args: &[String], name: &str) -> Result<String, String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|idx| args.get(idx + 1))
        .cloned()
        .ok_or_else(|| format!("missing required flag {name}"))
}

fn positional(args: &[String], index: usize) -> Result<String, String> {
    args.get(index)
        .cloned()
        .ok_or_else(|| format!("missing positional argument #{index}"))
}
