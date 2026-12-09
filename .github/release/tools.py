#!/usr/bin/env python3
"""Helpers for the optimized release build. Portable: runs the same on Linux, macOS and Windows runners.
Subcommands: sha256 FILE | fingerprint SERENYA RESONARE | check-lock LOCK | parse-pgo LOG | parse-bolt LOG YAML | manifest JSON_IN OUT"""
import hashlib, json, os, re, subprocess, sys

def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()

def git(repo, *args):
    return subprocess.check_output(['git', '-C', repo, *args], text=True).strip()

SERENYA_INPUTS = ['src', 'crates', 'vendor', 'language', 'assets', 'Cargo.toml', 'Cargo.lock']
RESONARE_EXCLUDE = {'.github', 'README.md', 'LICENSE', 'docs', 'tests', 'benches', '.gitignore', '.gitattributes'}

def inputs_digest(repo, rev, include=None, exclude=()):
    """Digest of the build inputs only (not .github, docs or history), so a history rewrite or a workflow edit keeps it."""
    lines = []
    for l in git(repo, 'ls-tree', rev).splitlines():
        meta, name = l.split(chr(9), 1)
        if (include is None or name in include) and name not in exclude:
            lines.append(meta.split()[2] + ' ' + name)   # object id and name
    return hashlib.sha256(chr(10).join(sorted(lines)).encode()).hexdigest()

def fingerprint(serenya, resonare, srev='HEAD', rrev='HEAD'):
    """Content fingerprints that survive a history rewrite: input digests and lockfile digests, not commit ids."""
    return {
        'serenya_inputs': inputs_digest(serenya, srev, include=SERENYA_INPUTS),
        'resonare_inputs': inputs_digest(resonare, rrev, exclude=RESONARE_EXCLUDE),
        'cargo_lock_sha256': hashlib.sha256(git_bytes(serenya, srev, 'Cargo.lock')).hexdigest(),
        'resonare_cargo_lock_sha256': hashlib.sha256(git_bytes(resonare, rrev, 'Cargo.lock')).hexdigest(),
    }

def git_bytes(repo, rev, path):
    return subprocess.check_output(['git', '-C', repo, 'show', f'{rev}:{path}'])

def read_lock(path):
    out = {}
    for line in open(path):
        line = line.strip()
        if line and not line.startswith('#') and '=' in line:
            k, v = line.split('=', 1); out[k.strip()] = v.strip()
    return out

def parse_pgo(log, total_functions=None):
    """Counts from LLVM's profile diagnostics in a build log (see -pgo-warn-missing-function)."""
    text = open(log, errors='replace').read()
    missing = len(set(re.findall(r'no profile data available for function (\S+)', text)))
    out_of_date = re.findall(r'of (\d+) functions, (\d+) have mismatched data', text)
    total = sum(int(a) for a, _ in out_of_date); bad = sum(int(b) for _, b in out_of_date)
    hash_mismatch = len(set(re.findall(r'Function control flow change detected \(hash mismatch\) (\S+)', text)))
    return {'functions_with_profile_records': total, 'mismatched': max(bad, hash_mismatch), 'missing_profile': missing,
            'functions_in_binary': total_functions,
            'mismatch_pct': round(100.0 * max(bad, hash_mismatch) / total, 2) if total else None,
            # coverage needs the real function count; without it the profile is reported as unverified, never as applied
            'coverage_pct': round(100.0 * (1 - missing / total_functions), 2) if total_functions else None}

def parse_bolt(log, yaml_path):
    """How much of the profile BOLT matched, from llvm-bolt's own output."""
    text = open(log, errors='replace').read()
    m = re.search(r'(\d+) out of (\d+) functions in the binary \(([\d.]+)%\) have non-empty execution profile', text)
    stale = re.search(r'(\d+) out of (\d+) functions? .*stale', text) or re.search(r'stale.*?(\d+)', text)
    yaml_funcs = 0
    if yaml_path and os.path.exists(yaml_path):
        with open(yaml_path, errors='replace') as f:
            yaml_funcs = sum(1 for l in f if l.startswith('  - name:'))
    matched = int(m.group(1)) if m else 0
    return {'functions_in_binary': int(m.group(2)) if m else None, 'functions_with_profile': matched,
            'profile_functions_in_yaml': yaml_funcs,
            'matched_pct_of_yaml': round(100.0 * matched / yaml_funcs, 2) if yaml_funcs else None,
            'stale_line': stale.group(0)[:160] if stale else None}

def fact(path, key, value):
    """Record one fact in the manifest. Dotted keys nest; a value that parses as JSON is stored as JSON."""
    data = json.load(open(path)) if os.path.exists(path) else {}
    try: value = json.loads(value)
    except ValueError: pass
    node = data
    parts = key.split('.')
    for part in parts[:-1]: node = node.setdefault(part, {})
    node[parts[-1]] = value
    json.dump(data, open(path, 'w'), indent=1, sort_keys=True)

def profile_config(cargo_toml):
    import tomllib
    prof = tomllib.load(open(cargo_toml, 'rb')).get('profile', {}).get('release', {})
    return {'lto': prof.get('lto'), 'codegen-units': prof.get('codegen-units'), 'opt-level': prof.get('opt-level'),
            'panic': prof.get('panic'), 'source': 'Cargo.toml [profile.release] (configuration)'}

if __name__ == '__main__':
    c = sys.argv[1]
    if c == 'sha256': print(sha256(sys.argv[2]))
    elif c == 'fingerprint': print(json.dumps(fingerprint(sys.argv[2], sys.argv[3], *(sys.argv[4:6] or ['HEAD', 'HEAD'])), indent=1))
    elif c == 'check-lock':
        lock = read_lock(sys.argv[2]); fp = fingerprint(sys.argv[3], sys.argv[4])
        keys = ['serenya_inputs', 'resonare_inputs', 'cargo_lock_sha256', 'resonare_cargo_lock_sha256']
        same = {k: lock.get(k) == fp[k] for k in keys}
        print(json.dumps({'exact': all(same.values()), 'fields': same, 'current': fp}))
    elif c == 'parse-pgo': print(json.dumps(parse_pgo(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3].isdigit() else None)))
    elif c == 'parse-bolt': print(json.dumps(parse_bolt(sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else None)))
    elif c == 'fact': fact(sys.argv[2], sys.argv[3], sys.argv[4])
    elif c == 'profile-config': print(json.dumps(profile_config(sys.argv[2])))
    elif c == 'xz-decompress':
        import lzma, shutil
        with lzma.open(sys.argv[2]) as i, open(sys.argv[3], 'wb') as o: shutil.copyfileobj(i, o)
    else: sys.exit('unknown subcommand')
