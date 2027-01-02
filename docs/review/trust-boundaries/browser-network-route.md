---
applyTo: "crates/horizon-core/src/browser/route.rs,crates/horizon-core/src/browser/route_switch.rs,crates/horizon-core/src/browser/manifest/route.rs,crates/horizon-core/src/browser/shared_session.rs,crates/horizon-ui/src/app/browser_route_requests.rs,crates/horizon-ui/src/app/browser_route_requests/**,crates/horizon-ui/src/mcp/route_dispatch.rs"
---

# Trust boundary of browser network routes

A network route sends the traffic of one local browser panel through a proxy
that the person configured, for example an SSH SOCKS tunnel to another
machine. Other open panels keep their network. A person sets the route in
the UI, and an agent sets it with `browser_create` (`route`) or with the public
`browser_route` MCP tool. This boundary covers the settings section
`browser_routes`, the route policy in `crates/horizon-core/src/browser/route.rs`,
the route of a live panel in `crates/horizon-core/src/browser/route_switch.rs`,
the profile groups in `crates/horizon-core/src/browser/shared_session.rs`, the
queue under `<runtime-root>/runtime/browser-route-requests/` and the host
handler in `crates/horizon-ui/src/app/browser_route_requests.rs`.

## What is untrusted

1. Every input to `browser_route` (`operation`, `panel_id`, `route`) and the
   `route` of a `browser_create` request. An agent can name any string.
2. Every file under `<runtime-root>/runtime/browser-route-requests/` and under
   the routed create queue `<runtime-root>/routed-sessions/`.
3. The pages that a routed panel opens. A page can try to learn the address of
   the machine around the proxy.

## What the code guarantees

1. **Names only.** An agent names a route; it never gives a proxy address.
   `RouteOperation` refuses unknown fields, and `set` accepts `direct` or a
   name of lowercase letters, digits, `.`, `_` and `-` (at most 64 characters).
   `list` and the panel manifest give the name and the proxy kind, never the
   address. The `default_route` in `list` gives only a name or `direct`.
   Neither tool can change the default of the home.
   An `egress_unreachable` refusal of a routed panel names the route,
   not the proxy.
2. **Checked proxies with no credential.** `BrowserRoutes::validate` refuses a
   duplicate name, the name `direct`, and a proxy that `Egress::parse` refuses:
   a credential, a path, a scheme other than `socks5`, `http` or `https`, and
   `socks5h`. The settings therefore hold no proxy password, and no log line or
   tool answer can carry one.
3. **No fallback to the direct network.** An unknown name is refused with
   `unknown_route`. Safari, a remote target and a page of a browser host refuse
   a route with `unsupported_backend`, and Firefox refuses an `https://` proxy.
   A routed create waits in its own queue, so a Horizon host that does not read
   routes never opens it as a direct panel. A saved panel restores behind the
   proxy that it saved. A backend switch keeps the route or is refused.
   Resolve the default before a new local panel selects a profile or sends its first request.
   An explicit name or `direct` overrides the default.
   This preference cannot enforce use of a proxy. A user or an agent can select a different network.
4. **One route for each browser process.** One browser process serves every
   page of a profile group. Local direct panels use the shared persistent
   `default` profile, while a routed create uses an isolated panel profile
   (`panel_local_id`) behind its proxy. `shared_session::acquire` refuses a
   page whose route differs from the route of the active browser
   (`shared_profile`). When a `default` panel changes to a route,
   `switch_route` stops its old tab and driver first and detaches that panel to
   an isolated routed profile. Sibling direct `default` panels stay untouched.
   Non-default duplicated shared sessions still refuse `switch_route` with
   `shared_profile`.
5. **The old browser stops first.** `switch_route` waits until the previous
   browser of the profile is gone before the replacement starts, so no request
   of the replacement leaves before its proxy applies.
6. **Name lookups at the proxy.** Chromium sends the host names of a
   `socks5://` route to the proxy, and Firefox starts with
   `network.proxy.socks_remote_dns`. Chromium starts with the WebRTC policy
   `disable_non_proxied_udp`, and Firefox with
   `media.peerconnection.ice.proxy_only_if_behind_proxy`.
7. **Workspace scope.** The host applies `set` only to a browser panel in the
   workspace of the calling agent panel. It refuses a panel that another agent
   drives (`owned_by_other_agent`) and a panel that a person steers
   (`user_active`). The queue files are private (`0700` directory, `0600`
   atomic files), and the actor and the host instance must match on
   cancellation and on the answer.
8. **The caller keeps the restarted panel.** The restarted driver writes a new
   manifest with no owner. A `set` that restarts its panel answers only when
   the replacement browser is ready, the panel is still in the workspace of
   the caller, and one locked write (`publish_requested_panel`, as for a
   create) has given the new manifest to the caller. Another agent that
   claims the panel during the restart wins it: the caller then gets
   `owned_by_other_agent`. A restart that fails or passes the request deadline
   answers `restart_failed` or `restart_timeout`, and the panel keeps its new
   route.

## What the code does not guarantee

1. **The proxy itself.** Horizon does not check where the proxy sends the
   traffic, which address it exits from, or that it is still the machine that
   the person named. A proxy that does not answer makes navigation fail with
   `egress_unreachable`.
2. **An `http://` or `https://` route resolves names locally in some cases.**
   Both engines send the host name to an HTTP proxy for each request, but an
   engine can still look up a name on this machine for a speculative
   connection. Use a `socks5://` route when no lookup may leave this machine.
3. **Traffic outside the browser.** The route applies to the browser process
   of the panel only. Downloads that the person opens later, other panels and
   other programs use the direct network.
4. **A changed route address.** A live panel keeps the proxy that it started
   with, and a saved panel restores with the proxy that it saved. Set the route
   again after a change of its address in the settings: `set` compares the
   whole route, so the panel restarts behind the new address.
