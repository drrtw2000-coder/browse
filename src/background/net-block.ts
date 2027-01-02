export * as NetBlock from "./net-block"
import { LABS_NET_BLOCK_KEY, NET_BLOCK_PERMISSIONS, NET_BLOCK_RULESET_ID, labToggle } from "../shared/protocol"
import { serialQueue } from "./serial"

// browse Labs (§9.2 spike): "Block analytics and ad trackers". Declarative net request has no per-tab scoping, so
// while the lab is on browse's bundled noise ruleset (public/rules/noise-block.json) blocks tracker requests in
// every tab. The ruleset is extension-owned and fixed: the relay can never select it and no agent-supplied
// pattern reaches it. Challenge scripts (Turnstile, hCaptcha, reCAPTCHA) live on other domains and the rules name
// only tracker domains, so they stay untouched. The permission is optional: the settings page asks for it when
// the user turns the lab on, and it's given back when the lab turns off. Default off.

const serially = serialQueue()

type DeclarativeNetRequestApi = {
  updateEnabledRulesets(options: { enableRulesetIds?: string[]; disableRulesetIds?: string[] }): Promise<void>
}

/** The declarativeNetRequest API, absent until its permission is granted. */
function api(): DeclarativeNetRequestApi | undefined {
  return (chrome as unknown as { declarativeNetRequest?: DeclarativeNetRequestApi }).declarativeNetRequest
}

/** Enables or disables the bundled ruleset to match the setting; turning the lab off returns the permission. */
function sync(): Promise<void> {
  return serially(async () => {
    const stored = await chrome.storage.local.get(LABS_NET_BLOCK_KEY)
    const on = labToggle(stored[LABS_NET_BLOCK_KEY]) === "on"
    const net = api()
    if (!net) return
    if (on) {
      await net.updateEnabledRulesets({ enableRulesetIds: [NET_BLOCK_RULESET_ID] })
    } else {
      await net.updateEnabledRulesets({ disableRulesetIds: [NET_BLOCK_RULESET_ID] })
      await chrome.permissions.remove(NET_BLOCK_PERMISSIONS)
    }
  })
}

/** Call while the worker starts: reconcile the ruleset with the setting (Chrome keeps the enabled state). */
export function start() {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && LABS_NET_BLOCK_KEY in changes) void sync().catch(() => undefined)
  })
  void sync().catch(() => undefined)
}
