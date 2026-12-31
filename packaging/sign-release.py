"""Build exact-byte Ed25519 signed manifest. Python is release tooling only."""
import argparse, hashlib, json, os, pathlib, subprocess
parser = argparse.ArgumentParser()
parser.add_argument("version")
parser.add_argument("repository")
parser.add_argument("directory", type=pathlib.Path)
parser.add_argument("key", type=pathlib.Path)
parser.add_argument("--public-key", required=True, help="Pinned raw Ed25519 public key (hex)")
args=parser.parse_args()
suffixes={"windows-x64":"windows-x64-setup.exe","macos-arm64":"macos-arm64.dmg","linux-deb-x64":"ubuntu-x64.deb","linux-arch-x64":"cachyos-x64.pkg.tar.zst"}
actual_pub=subprocess.check_output(["openssl","pkey","-in",str(args.key),"-pubout","-outform","DER"])[-32:].hex()
if actual_pub != args.public_key.strip().lower(): raise SystemExit("Private key does not match the app's pinned public key")
assets=[]
for platform,suffix in suffixes.items():
    filename=f"Creatora-Codex-Switch-{args.version}-{suffix}"
    path=args.directory/filename
    with path.open("rb") as stream: digest=hashlib.file_digest(stream,"sha256").hexdigest()
    assets.append({"platform":platform,"filename":filename,"url":f"https://github.com/{args.repository}/releases/download/v{args.version}/{filename}","sha256":digest,"size":path.stat().st_size})
manifest=args.directory/"latest.json"
manifest.write_bytes(json.dumps({"version":args.version,"assets":assets},separators=(",",":")).encode())
subprocess.run(["openssl","pkeyutl","-sign","-inkey",str(args.key),"-rawin","-in",str(manifest),"-out",str(manifest)+".sig"],check=True)
