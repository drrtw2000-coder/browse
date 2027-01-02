import { afterAll, beforeEach, expect, test } from "bun:test"
import { installChrome, settle } from "./chrome-stub"

// The Labs tracker blocking (§9.2 spike): browse's bundled ruleset follows the setting, and turning the lab off
// gives the permission back. Only the extension toggle can select the ruleset; the relay never sees it.

const stub = installChrome()
const { NetBlock } = await import("../src/background/net-block")

const KEY = "labsNetBlock"
const api = stub.chrome as unknown as Record<string, unknown>
const before = { declarativeNetRequest: api.declarativeNetRequest, permissions: api.permissions }

const updates: unknown[] = []
const removed: unknown[] = []

const drain = async () => {
  for (let i = 0; i < 5; i++) await settle()
}

beforeEach(async () => {
  await stub.chrome.storage.local.remove(KEY)
  await drain()
  updates.length = 0
  removed.length = 0
})

api.declarativeNetRequest = { updateEnabledRulesets: async (options: unknown) => void updates.push(options) }
api.permissions = { remove: async (permissions: unknown) => void removed.push(permissions) }
NetBlock.start()

afterAll(async () => {
  await stub.chrome.storage.local.remove(KEY)
  await drain()
  Object.assign(api, { declarativeNetRequest: before.declarativeNetRequest, permissions: before.permissions })
})

test("the bundled ruleset follows the Labs setting, and turning it off gives the permission back", async () => {
  await stub.chrome.storage.local.set({ [KEY]: "on" })
  await drain()
  expect(updates).toEqual([{ enableRulesetIds: ["noise"] }])
  expect(removed).toEqual([])
  await stub.chrome.storage.local.set({ [KEY]: "off" })
  await drain()
  expect(updates).toEqual([
    { enableRulesetIds: ["noise"] },
    { disableRulesetIds: ["noise"] },
  ])
  expect(removed).toEqual([{ permissions: ["declarativeNetRequest"] }])
})
