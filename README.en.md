# AWG Manager

> [Russian](README.md)

> A web panel for AmneziaWG and WireGuard tunnels on Keenetic routers with Entware.

> **Disclaimer:** AWG Manager is an independent open-source project, not affiliated with [Amnezia.org](https://amnezia.org), Keenetic or [SagerNet](https://github.com/SagerNet/sing-box) (Sing-box), and is not an official product of any of them. The program is in a state of perpetual BETA.

There are two versions now:

- **3.0 is a beta.** Rewritten in Rust: a small core and components you install if you want them. A new panel in the style of the router's web interface.
- **2.22.x is the stable version.** It still gets fixes. [How to install it](#stable-version-222x).

---

## 3.0 is not an upgrade of 2.x

It is a different package: `awgm`, not `awg-manager`. The two cannot be installed together, and no settings are carried over from 2.x: you set everything up again.

> **Do you run your own WireGuard/AmneziaWG server on the router, created in AWG Manager 2.x?** Removing 2.x erases it together with the client keys: your clients lose their connection. 3.0 has a server, but you have to create it again, and every client needs a new file.

Removing `awg-manager` erases what it created: tunnels, the WireGuard/AmneziaWG server with its clients, DNS routes, device routes, access policies, sing-box proxies.

## What 3.0 has

- AmneziaWG and WireGuard tunnels: import of `.conf` files and `vpn://` links, connection check, traffic graph, speed test.
- Tunnels created in Keenetic itself.
- “Overview”, “Traffic monitor”, “Internet access”, “Log”, “Diagnostics”.
- Updates from the panel.
- Optional components: “Routing and proxies (FIRC)” or “Routing and proxies (Shoes)” from subscriptions and links, “Free VPN” (Cloudflare WARP and ProtonVPN), “AmneziaWG server”, “PhobosWG”, “Connections”, “Access policies”, “Backup” (tunnels, panel and component settings in one file), “Terminal”.

What is still missing and what does not work yet is listed in [CHANGELOG.md](CHANGELOG.md) (in Russian).

## Requirements

- A Keenetic router with KeeneticOS **5.0 or newer** and Entware. 4.x is not supported.
- Architecture `mipsel-3.4`, `mips-3.4` or `aarch64-3.10`. The beta has not been tested on mips and aarch64.
- The **WireGuard VPN** firmware component.
- Tunnels of the kernel module kind are not available on every model and firmware.

## Installing the beta

1. If 2.x is installed, download the `.conf` of every tunnel (and of the server clients, if you have a server): removal erases them. Save your domain and address lists, subscription links and a settings backup.
2. Connect to the router over SSH from your home network. The panel terminal will not do.
3. Remove 2.x:

```sh
opkg remove awgmautolist   # if installed
opkg remove awg-manager    # if installed
```

4. Install the beta:

```sh
opkg update
wget -qO- http://repo.hoaxisr.ru/beta/install.sh | sh
```

5. Open `http://<router address>:2222` (usually `http://192.168.1.1:2222`). `/opt/etc/init.d/S99awgm status` also shows the panel address.
6. Sign in: “Router” takes the router administrator's login and password, “Entware” takes an Entware account. If the Entware password is still the default one, change it first with `passwd`.
7. “Tunnels” → “Add tunnel”. Components are under “Updates and components”, button “Change the set of components”.

By default the panel is open only on the home network.

## Updating and removing 3.0

Update: “Updates and components” → “Update to …”. From the first two betas, only in the router console:

```sh
opkg update
opkg upgrade awgm
```

Remove:

```sh
opkg remove awgm
```

Settings stay in `/opt/etc/awgm`, and the panel picks them up if you install it again. To erase everything:

```sh
rm -rf /opt/etc/awgm
rm -f /opt/etc/opkg/awgm.conf
```

## Third-party components

You can build your own feature as a separate component and keep it in your own repository. It installs from an `https://` link to an archive or from a `.tar.zst` file. AWG Manager does not check such components, and they run with full rights on the router. See [rust/MODULES.md](rust/MODULES.md) and [CONTRIBUTING.md](CONTRIBUTING.md) (in Russian).

---

## Stable version 2.22.x

This is what 2.22.x looks like:

![awgm-showcase](https://raw.githubusercontent.com/hoaxisr/awg-manager/develop/scripts/dev/awgm-showcase.webp)

### Features

- Manage AmneziaWG/Sing-box tunnels from a browser
- Add, remove, and monitor peers
- Speed test with real-time display
- Traffic graph with 1h / 3h / 24h periods
- Create AWG servers on the router
- DNS routing through tunnels, with support for NDMS system WireGuard interfaces and the Sing-box rule system
- Real-time connection status view
- Works on Keenetic routers with Entware (OPKG)

### Requirements

- A Keenetic router with Entware support and the WireGuard component installed

### Installation

If 3.0 is installed, remove it first: `opkg remove awgm`.

curl is not required — the installation uses the built-in busybox wget (useful on devices with little internal storage):

```sh
opkg update && opkg upgrade
wget -qO- http://repo.hoaxisr.ru/install.sh | sh
```

Alternative via GitHub (HTTPS): curl is needed, since the firmware's busybox wget may not support HTTPS:
```sh
opkg install curl
curl -sL https://raw.githubusercontent.com/hoaxisr/awg-manager/develop/scripts/install.sh | sh
```

After installation, the web interface is available at the router's address, usually on port 2222.

### Uninstallation

```sh
opkg remove --force-removal-of-dependent-packages awg-manager
rm -rf /opt/etc/awg-manager /opt/etc/awg-manager.pre-restore-*
```

The `--force-removal-of-dependent-packages` flag also removes packages that depend on the panel; without it opkg refuses while dependent packages are installed.

`awg-manager.pre-restore-*` are copies of the data directory left behind by restoring from a backup in versions before 2.19.10.

### MCP server (access for AI agents, 2.22.x only)

awg-manager can expose its functions to AI agents (Claude Code, Cursor, Claude Desktop) over the MCP protocol.

1. Settings → "MCP server" → enable.
2. "Create key" — the key is shown only once; ready-made snippets for clients are provided there as well.
3. Connect: `claude mcp add --transport http awg-manager http://<router>:2222/mcp --header "Authorization: Bearer <key>"`.
   Via KeenDNS: `https://<domain>/mcp`.

Access is by key only (even if web interface authentication is turned off). Agents can view status, logs, tunnels, and routes and make safe changes (starting/stopping tunnels, DNS/static/client routes, sing-box). They can also analyze how a domain or address is routed, check the external IP through a tunnel, view proxies, subscriptions, server groups, and sing-box router rules, enable and disable subscriptions, switch their mode and choose their server, create server groups and change their members, choose the outbound for DNS servers (detour) and for rule set downloads, create aggregate groups from subscriptions and add a server to a pasted subscription, view the sing-box router's state and mode, its DNS rules and DNS Rewrite entries, create, edit, reorder and delete router rules and rule sets, change the final outbound, route DNS and IP lists through several targets (tunnels, NDMS interfaces, WAN) with a kill switch, excludes and subscriptions, create, refresh and delete sing-box subscriptions and hand-configured proxies, change individual tunnel settings (MTU, DNS, keepalive, connection, health check, AmneziaWG obfuscation), view sing-box connections with their outbound and matched rule, explain routes including the sing-box rules, diagnose a single tunnel, manage access policies (create, interfaces and their order, move devices), switch the sing-box router mode and settings, edit the expert 90-user.json config, create and configure WireGuard servers on the router, view and update geo files, and manage the clients of the built-in WG server. sing-box router edits go into a draft shared with the web interface and take effect only once applied; subscription edits apply at once. DNS Rewrite entries can be listed, added, replaced and deleted: they save immediately to a separate slot, including in fakeip-tun. Read the list again and pass its revision before an update or deletion; preset-managed entries are protected. A key can be issued as read-only — then any tool that changes the router will be refused. Deleting AmneziaWG/WireGuard tunnels, backups, updates, and file access are not available via MCP. Deletions via MCP are irreversible — what is deleted cannot be restored via MCP, so the client flags these tools as destructive and usually asks for confirmation. AWGM Route via MCP: reads cover groups and their rules, tunnels, the state of the firc package and its migration, and the daemon's decision journal (which group took a domain and which connections went past the tunnel); changes cover start, stop and restart, adding and removing a group's own rules, and downloading its lists again. Groups themselves, their outbounds, lists and AWGM Route tunnels are edited in the web interface. The sing-box outbounds through AWG and "Keenetic cloud through a tunnel" can be read as well.

Before issuing a key, keep in mind:

- **The key is the endpoint's only protection from the outside.** Limiting failed attempts works only for clients on the local network: behind the KeenDNS reverse proxy, all remote clients arrive from the proxy's own address (127.0.0.1), so counting by IP would not protect anything there — on the contrary, any remote client could lock out everyone else with a couple of wrong keys. That is why the limit is not applied at all to loopback requests, and protection against brute force from outside comes from the key length (256 bits): store the key like a password and revoke it as soon as it is no longer needed.
- **The key gives access to VPN private keys.** The `export_tunnel_config` tool returns the entire tunnel configuration, including `PrivateKey`. This means anyone who has the MCP key (and the agent you gave it to) can export the private keys of all tunnels on the router. Issue the key only to clients you trust as much as the router itself.

---

## About the project

AWG Manager was created as an independent tool for managing AmneziaWG/WireGuard tunnels directly on the router, without the CLI.

The project is **not affiliated with Amnezia.org**, and is not developed or supported by the Amnezia team. AmneziaWG is used as a transport protocol.
The project is **not affiliated with SagerNet**, and is not developed or supported by the SagerNet team. Sing-box is used as a transport protocol in 2.22.x; 3.0 does not have it.

---

## Community

Telegram: [@awgmanager](https://t.me/awgmanager) (in Russian)

---

## Support the project

If you have a few spare shekels, enjoyed having your questions go unanswered, are ready to solve problems on your own, and appreciated the "not a day without a new bug" approach, then:

You can share the wealth and give us a chance to breed new problems where everything worked just fine yesterday:

**USDT / ETH:** `0x7eae43b82157f2e4ea233eddf5d9ce19a1064f04`

**USDT / Tron:** `TDisGwxj2AopFzT2VQ9JwY6QDyjChUP5EA`

**Boosty:** https://boosty.to/awgm_hoaxisr/donate (in Russian)

**YooMoney:** https://yoomoney.ru/fundraise/1GF36UHR07L.260312 (in Russian)

**Or any amount:** https://yoomoney.ru/to/4100119477098112/0 (in Russian)

---

## Useful links

Install and manage an AmneziaWG server - https://github.com/bivlked/amneziawg-installer

Another way to manage an AmneziaWG server - https://github.com/pumbaX/awg-multi-script

Docker image of an AmneziaWG server - https://github.com/AYastrebov/docker-amneziawg

Project documentation (covers 2.22.x only for now, in Russian) - https://awgm.hoaxisr.ru/install/
