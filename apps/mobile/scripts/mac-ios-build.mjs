// Builds the iPhone app on the Mac mini over ssh (ADR-010 section 3). Node, not bash, because sambl
// checks on the PC run under cmd.exe:
//
//   node apps/mobile/scripts/mac-ios-build.mjs --simulator [--keep]
//   node apps/mobile/scripts/mac-ios-build.mjs --device [--install]
//   sambl check run --where local --commands "node apps/mobile/scripts/mac-ios-build.mjs --simulator"
//
// What it does:
//   1. Refuses to start while another xcodebuild runs on the Mac (other workspaces build there too).
//   2. Sends `git archive HEAD` of apps/mobile, packages/wire/schema and packages/ui/package.json
//      (gen-terminal-page reads xterm's pinned version there) into ~/sambl/<run>/mobile-<sha>-<mode>
//      on the Mac. Only HEAD is built: commit first. Nothing else on the Mac changes.
//   3. With node 24 first on PATH: pnpm install --frozen-lockfile, the terminal page
//      (scripts/gen-terminal-page.mjs; the install runs no scripts), expo prebuild --platform ios
//      --clean (pod install included), then xcodebuild Release.
//        --simulator  -sdk iphonesimulator, signed ad hoc (CODE_SIGN_IDENTITY=-, no account): unsigned,
//                     the app has no entitlements and expo-secure-store's keychain writes fail
//                     ("A required entitlement is not present"), so pairing cannot save its token.
//        --device     -sdk iphoneos for the connected iPhone, automatic signing with the Personal Team
//                     the user signed in to Xcode with (--team, else the one free team in Xcode's
//                     settings), -allowProvisioningUpdates -allowProvisioningDeviceRegistration.
//                     The worker never signs in; the user does, in Xcode, Settings, Accounts.
//   4. Checks that the generated App Store icon has no alpha channel (sips).
//   5. --install (device only): xcrun devicectl device install app on the iPhone, then tries to launch
//      it (the first launch fails until the user trusts the developer on the phone).
//      The simulator smoke run is verify-ios-simulator-smoke.mjs, which calls this script with
//      --simulator --keep and then drives a simulator of its own.
//      A device build runs in a Terminal window on the Mac (--in-terminal, below): codesign needs
//      the login keychain, which ssh sessions see locked.
//   6. Removes its folder on the Mac unless --keep is given.
//
// Options:
//   --host <ssh alias>   the Mac (default SAMBL_MAC_HOST, else "mac", an entry of ~/.ssh/config)
//   --ssh <program>      the ssh client (default SAMBL_MAC_SSH, else ssh on PATH)
//   --team <id>          Apple team for --device (default: the single Personal Team in Xcode)
//   --udid <id>          the iPhone (default: the single connected physical iPhone)
//   --bundle-id <id>     bundle identifier (default dev.sambl.app, app.config.ts)
//   --reuse              reuse a folder kept by an earlier --keep run of the same commit and mode:
//                        no upload, install or prebuild; xcodebuild only redoes what changed
//   --in-terminal        run in a Terminal window of the user logged in at the Mac (default for
//                        --device: code signing needs the login keychain, locked over ssh)
//   --no-terminal        run in the ssh session (simulator default; a device build then needs the
//                        keychain unlocked for ssh sessions)
//   --keep               keep the folder on the Mac
//   --timeout <minutes>  time limit for the remote work (default 45); the remote process group is
//                        killed when it runs out, when this script is stopped, or when ssh drops
//
// Personal data (team ids, device names, the Mac's address) is printed, never written to the repo.
import { execFileSync, spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '../../..');

function parseArgs(argv) {
  const opts = {
    mode: null,
    host: process.env.SAMBL_MAC_HOST || 'mac',
    ssh: process.env.SAMBL_MAC_SSH || 'ssh',
    team: '',
    udid: '',
    bundleId: '',
    install: false,
    keep: false,
    reuse: false,
    inTerminal: null,
    timeoutMin: 45,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const value = () => {
      const v = argv[++i];
      if (v === undefined) throw new Error(`${a} needs a value`);
      return v;
    };
    if (a === '--simulator') opts.mode = 'simulator';
    else if (a === '--device') opts.mode = 'device';
    else if (a === '--install') opts.install = true;
    else if (a === '--keep') opts.keep = true;
    else if (a === '--reuse') opts.reuse = true;
    else if (a === '--in-terminal') opts.inTerminal = true;
    else if (a === '--no-terminal') opts.inTerminal = false;
    else if (a === '--host') opts.host = value();
    else if (a === '--ssh') opts.ssh = value();
    else if (a === '--team') opts.team = value();
    else if (a === '--udid') opts.udid = value();
    else if (a === '--bundle-id') opts.bundleId = value();
    else if (a === '--timeout') opts.timeoutMin = Number(value());
    else throw new Error(`unknown option ${a}`);
  }
  if (!opts.mode) throw new Error('say --simulator or --device');
  if (opts.install && opts.mode !== 'device') throw new Error('--install needs --device');
  if (!(opts.timeoutMin > 0)) throw new Error('--timeout needs minutes');
  if (opts.inTerminal === null) opts.inTerminal = opts.mode === 'device';
  for (const [name, v] of [['--team', opts.team], ['--udid', opts.udid], ['--bundle-id', opts.bundleId]]) {
    if (v && !/^[A-Za-z0-9.-]+$/.test(v)) throw new Error(`${name} has unexpected characters`);
  }
  return opts;
}

// The remote side: one bash script, run in its own process group (perl setpgrp) so it can be killed
// as a whole. Arguments come as environment variables checked above or made here.
const REMOTE = String.raw`
set -euo pipefail
export PATH=/opt/homebrew/opt/node@24/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin
export LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 CI=1 EXPO_NO_TELEMETRY=1
unset DEVELOPER_DIR
PGID=$$
echo "remote-pgid $PGID"
# ssh dropping (this script's caller stopped) closes stdin: stop the whole group then. No
# inherited stdout, so nothing holds the ssh session open (macOS bash 3.2: read -t gives 1 on timeout).
if [ "$WATCH_STDIN" = 1 ]; then
  ( cat >/dev/null; kill -TERM -- -$PGID ) <&0 >/dev/null 2>&1 &
  WATCH=$!
else
  WATCH=
fi
( sleep "$LIMIT_S" </dev/null >/dev/null 2>&1; echo "remote time limit ($LIMIT_S s) reached"; kill -TERM -- -$PGID ) </dev/null &
TIMER=$!
trap 'exit 143' TERM INT
finish() {
  code=$?
  pkill -P $TIMER 2>/dev/null || true
  [ -n "$WATCH" ] && { pkill -P $WATCH 2>/dev/null; kill $WATCH 2>/dev/null; }
  kill $TIMER 2>/dev/null || true
  if [ "$KEEP" != 1 ]; then rm -rf "$DIR"; rmdir "$(dirname "$DIR")" 2>/dev/null || true; else echo "kept $DIR"; fi
  echo "remote-exit $code"
}
trap finish EXIT
exec </dev/null
cd "$DIR/apps/mobile"

step() { echo; echo "== $* ($(date +%H:%M:%S))"; }

if [ "$MODE" = device ]; then
  step "team and iPhone"
  if [ -z "$TEAM" ]; then
    TEAM=$(plutil -extract IDEProvisioningTeamByIdentifier json -o - "$HOME/Library/Preferences/com.apple.dt.Xcode.plist" 2>/dev/null \
      | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const t=new Set();for(const l of Object.values(JSON.parse(s||"{}")))for(const e of l)if(e.teamType==="Personal Team"||e.isFreeProvisioningTeam)t.add(e.teamID);if(t.size!==1){console.error("Personal Teams in Xcode: "+t.size+" (sign in to Xcode, Settings, Accounts, or pass --team)");process.exit(1)}console.log([...t][0])})')
  fi
  echo "team $TEAM"
  echo "signing identities in the keychain:"
  security find-identity -v -p codesigning | sed 's/^/  /'
  if [ -z "$UDID" ]; then
    xcrun devicectl list devices --json-output "$DIR/devices.json" >/dev/null
    UDID=$(node -e 'const j=require(process.argv[1]);const d=(j.result.devices||[]).filter(d=>d.hardwareProperties?.reality==="physical"&&d.hardwareProperties?.platform==="iOS"&&d.connectionProperties?.pairingState==="paired"&&d.connectionProperties?.tunnelState!=="unavailable");if(d.length!==1){console.error("connected iPhones: "+d.length+" (connect and unlock the phone, trust this Mac, or pass --udid)");process.exit(1)}console.error("iPhone: "+d[0].deviceProperties.name+", iOS "+d[0].deviceProperties.osVersionNumber+", developer mode "+d[0].deviceProperties.developerModeStatus);console.log(d[0].hardwareProperties.udid)' "$DIR/devices.json")
  fi
  echo "udid $UDID"
  export SAMBL_IOS_TEAM_ID=$TEAM
fi
[ -n "$BUNDLE_ID" ] && export SAMBL_IOS_BUNDLE_ID=$BUNDLE_ID

if [ "$REUSE" != 1 ]; then
  step "pnpm install"
  pnpm install --frozen-lockfile
  step "terminal page"
  node scripts/gen-terminal-page.mjs
  step "expo prebuild"
  npx expo prebuild --platform ios --clean
fi
WS=$(ls -d ios/*.xcworkspace | head -1)
SCHEME=$(basename "$WS" .xcworkspace)
echo "workspace $WS, scheme $SCHEME"

step "App Store icon alpha"
ICON=$(ls ios/"$SCHEME"/Images.xcassets/AppIcon.appiconset/*.png | head -1)
sips -g hasAlpha -g pixelWidth "$ICON" | sed 's/^/  /'
if sips -g hasAlpha "$ICON" | grep -q 'hasAlpha: yes'; then echo "icon-alpha FAIL: $ICON has an alpha channel"; exit 3; fi
echo "icon-alpha ok"

if [ "$MODE" = simulator ]; then
  step "xcodebuild Release iphonesimulator"
  xcodebuild -workspace "$WS" -scheme "$SCHEME" -configuration Release -sdk iphonesimulator \
    -destination 'generic/platform=iOS Simulator' -derivedDataPath build \
    CODE_SIGN_IDENTITY=- build -quiet
  APP=$(ls -d build/Build/Products/Release-iphonesimulator/*.app | head -1)
else
  step "xcodebuild Release iphoneos (team $TEAM, automatic signing)"
  xcodebuild -workspace "$WS" -scheme "$SCHEME" -configuration Release -sdk iphoneos \
    -destination "id=$UDID" -derivedDataPath build \
    -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
    CODE_SIGN_STYLE=Automatic DEVELOPMENT_TEAM="$TEAM" build -quiet
  APP=$(ls -d build/Build/Products/Release-iphoneos/*.app | head -1)
  step "signature"
  codesign -dv "$APP" 2>&1 | grep -E '^(Identifier|TeamIdentifier|Authority)=' | sed 's/^/  /' || true
  PROFILE="$APP/embedded.mobileprovision"
  if [ -f "$PROFILE" ]; then
    security cms -D -i "$PROFILE" > "$DIR/profile.plist"
    echo "  profile $(plutil -extract Name raw -o - "$DIR/profile.plist"), expires $(plutil -extract ExpirationDate raw -o - "$DIR/profile.plist")"
  fi
fi
echo "app $APP"
du -sh "$APP" | sed 's/^/  size /'
plutil -extract CFBundleIdentifier raw -o - "$APP/Info.plist" | sed 's/^/  bundle id /'
# plutil prints no newline at the end: echo adds it, so the next line (remote-ok) stays on its own.
echo "  ATS $(plutil -extract NSAppTransportSecurity json -o - "$APP/Info.plist" 2>/dev/null || echo defaults)"

if [ "$INSTALL" = 1 ]; then
  step "install on the iPhone"
  xcrun devicectl device install app --device "$UDID" "$APP"
  BID=$(plutil -extract CFBundleIdentifier raw -o - "$APP/Info.plist")
  step "launch"
  if xcrun devicectl device process launch --device "$UDID" "$BID"; then
    echo "launch ok"
  else
    echo "launch refused: on the phone trust the developer (Settings, General, VPN & Device Management), unlock it, then open Sambl"
  fi
fi
echo "remote-ok"
`;

function sh(cmd, args, opts = {}) {
  return execFileSync(cmd, args, { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], ...opts }).trim();
}

/** Runs ssh with `remoteCmd`; `input` (a Buffer or a stream) goes to its stdin. Resolves with the exit code. */
function ssh(opts, remoteCmd, { input, onLine, keepStdinOpen } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(opts.ssh, ['-o', 'BatchMode=yes', '-o', 'ServerAliveInterval=30', opts.host, remoteCmd], {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    child.on('error', reject);
    let buf = '';
    const out = (chunk, stream) => {
      buf += chunk.toString('utf8');
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i).replace(/\r$/, '');
        buf = buf.slice(i + 1);
        if (onLine) onLine(line);
        stream.write(line + '\n');
      }
    };
    child.stdout.on('data', (c) => out(c, process.stdout));
    child.stderr.on('data', (c) => out(c, process.stderr));
    child.on('close', (code) => {
      if (buf) process.stdout.write(buf + '\n');
      resolve(code ?? 1);
    });
    if (input && typeof input.pipe === 'function') input.pipe(child.stdin);
    else {
      if (input) child.stdin.write(input);
      if (!keepStdinOpen) child.stdin.end();
    }
    ssh.current = child;
  });
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const sha = sh('git', ['rev-parse', '--short=12', 'HEAD']);
  const dirty = sh('git', ['status', '--porcelain', '--', 'apps/mobile', 'packages/wire/schema']);
  if (dirty) console.log(`note: uncommitted changes under apps/mobile or packages/wire/schema are not built (HEAD ${sha} is)`);
  const run = (process.env.SAMBL_RUN_ID || 'manual').replace(/[^A-Za-z0-9-]/g, '');
  const rel = `sambl/${run}/mobile-${sha}-${opts.mode}`;
  console.log(`mac-ios-build: ${opts.mode}${opts.install ? ' + install' : ''}, HEAD ${sha}, ~/${rel} on ${opts.host}`);

  const busy = await capture(opts, 'pgrep -fl xcodebuild || true');
  if (busy.trim()) {
    console.error(`another xcodebuild runs on the Mac, try again later:\n${busy}`);
    return 2;
  }

  if (opts.reuse) {
    if ((await ssh(opts, `test -d ~/${rel}/apps/mobile/ios`)) !== 0) {
      console.error(`--reuse: no kept folder in ~/${rel}`);
      return 2;
    }
  } else {
    console.log('sending the source (git archive)');
    const archive = spawn('git', ['-c', 'core.autocrlf=false', '-c', 'core.eol=lf', 'archive', '--format=tar', 'HEAD', '--', 'apps/mobile', 'packages/wire/schema', 'packages/ui/package.json'], {
      cwd: repo,
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    const code = await ssh(opts, `rm -rf ~/${rel} && mkdir -p ~/${rel} && tar -xf - -C ~/${rel}`, { input: archive.stdout });
    if (code !== 0) {
      console.error(`sending the source failed (ssh exit ${code})`);
      return code;
    }
  }

  const env = {
    MODE: opts.mode,
    DIR: `$HOME/${rel}`,
    TEAM: opts.team,
    UDID: opts.udid,
    BUNDLE_ID: opts.bundleId,
    INSTALL: opts.install ? 1 : 0,
    KEEP: opts.keep ? 1 : 0,
    REUSE: opts.reuse ? 1 : 0,
    WATCH_STDIN: opts.inTerminal ? 0 : 1,
    LIMIT_S: Math.round(opts.timeoutMin * 60),
  };
  const assign = Object.entries(env)
    .map(([k, v]) => `${k}="${v}"`)
    .join(' ');
  // The script goes in a file first: stdin of the run stays open as the "caller alive" signal.
  // LF only: a checkout with core.autocrlf gives this file CRLF, which bash rejects.
  const script = Buffer.from(REMOTE.replace(/\r\n/g, '\n'));
  if ((await ssh(opts, `cat > ~/${rel}/.mac-ios-build.sh`, { input: script })) !== 0) return 1;

  let pgid = null;
  let ok = false;
  const stop = async (why) => {
    console.error(`stopping (${why})`);
    if (pgid) await capture(opts, `kill -TERM -- -${pgid} 2>/dev/null; true`).catch(() => {});
    process.exit(130);
  };
  process.on('SIGINT', () => stop('interrupted'));
  process.on('SIGTERM', () => stop('terminated'));
  const localLimit = setTimeout(() => stop('time limit'), (opts.timeoutMin * 60 + 60) * 1000);
  const started = Date.now();
  const onLine = (line) => {
    const m = /^remote-pgid (\d+)$/.exec(line);
    if (m) pgid = m[1];
    if (line === 'remote-ok') ok = true;
  };
  const launch = `env ${assign} perl -e 'setpgrp(0,0); exec @ARGV' /bin/bash ~/${rel}/.mac-ios-build.sh`;
  let code;
  if (!opts.inTerminal) {
    code = await ssh(opts, launch, { keepStdinOpen: true, onLine });
  } else {
    // Code signing needs the login keychain, which is locked in ssh sessions (codesign fails with
    // errSecInternalComponent). So the script runs in a Terminal window of the user logged in at
    // the Mac (open -a Terminal), its output copied to a log beside the folder that this side
    // follows. On a first build macOS may ask whether codesign may use the key: Always Allow.
    const side = `~/${rel}.terminal`;
    const command = [
      '#!/bin/bash',
      'clear',
      `echo "Sambl: building the iPhone app (${opts.mode}${opts.install ? ' + install' : ''}), started from the PC. Close this window when it says done."`,
      `${launch} </dev/null 2>&1 | tee "$HOME/${rel}.terminal.log"`,
      `echo "\${PIPESTATUS[0]}" > "$HOME/${rel}.terminal.exit"`,
      `echo; echo "done (exit $(cat "$HOME/${rel}.terminal.exit")); you can close this window."`,
      '',
    ].join('\n');
    const opened = await ssh(opts, `rm -f ${side}.log ${side}.exit && cat > ${side}.command && chmod +x ${side}.command && open -a Terminal ${side}.command`, { input: Buffer.from(command) });
    if (opened !== 0) {
      console.error('could not open a Terminal window on the Mac (is the user logged in at the Mac?)');
      return 1;
    }
    console.log('running in a Terminal window on the Mac; following its log');
    const follow = [
      `n=0; while [ ! -f ${side}.log ] && [ $n -lt 60 ]; do sleep 1; n=$((n+1)); done`,
      `[ -f ${side}.log ] || { echo "terminal-exit 1 (the window never started)"; exit 0; }`,
      `tail -n +1 -f ${side}.log & T=$!`,
      `while [ ! -f ${side}.exit ]; do sleep 2; done; sleep 1; kill $T`,
      `echo "terminal-exit $(cat ${side}.exit)"`,
      `rm -f ${side}.log ${side}.exit ${side}.command; rmdir ~/sambl/${run} 2>/dev/null; true`,
    ].join('; ');
    await ssh(opts, follow, {
      onLine: (line) => {
        onLine(line);
        const m = /^terminal-exit (\d+)/.exec(line);
        if (m) code = Number(m[1]);
      },
    });
    code ??= 1;
  }
  clearTimeout(localLimit);
  const secs = Math.round((Date.now() - started) / 1000);
  console.log(`mac-ios-build: ${ok && code === 0 ? 'ok' : `failed (exit ${code})`} after ${Math.floor(secs / 60)} min ${secs % 60} s`);
  return ok && code === 0 ? 0 : code || 1;
}

function capture(opts, remoteCmd) {
  return new Promise((resolve, reject) => {
    const child = spawn(opts.ssh, ['-o', 'BatchMode=yes', opts.host, remoteCmd], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
    let out = '';
    child.stdout.on('data', (c) => (out += c));
    child.on('error', reject);
    child.on('close', () => resolve(out));
  });
}

main().then(
  (code) => process.exit(code),
  (err) => {
    console.error(`mac-ios-build: ${err.message}`);
    process.exit(1);
  },
);
