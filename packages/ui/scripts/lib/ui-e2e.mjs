// Shared browser steps for the UI e2e scripts (v4 markup).
// Since the Overview redesign the UI opens on the Overview (.hc-home[data-open="true"]), which covers
// the sidebar and the Plan view (both inert under it): close it after every page load before clicking
// sidebar rows or Plan view items. Esc closes it; Ctrl+Shift+D toggles it.

/** Close the Overview if it is showing and wait until it is gone. */
export async function closeOverview(page, { timeout = 10_000 } = {}) {
  const open = page.locator('.hc-home[data-open="true"]');
  if (!(await open.count())) return false;
  await page.keyboard.press('Escape');
  try {
    await open.waitFor({ state: 'detached', timeout });
  } catch {
    // A focused element may swallow the first Esc (a dialog, an xterm): toggle it instead.
    await page.keyboard.press('Control+Shift+D');
    await open.waitFor({ state: 'detached', timeout });
  }
  return true;
}

/** Open the Overview (Ctrl+Shift+D) when it is not showing. */
export async function openOverview(page, { timeout = 10_000 } = {}) {
  const open = page.locator('.hc-home[data-open="true"]');
  if (await open.count()) return;
  await page.keyboard.press('Control+Shift+D');
  await open.waitFor({ state: 'attached', timeout });
}

/** Load `url` and land on the Plan view / sidebar with the Overview closed. */
export async function gotoClosed(page, url, opts) {
  await page.goto(url, opts);
  await page.waitForSelector('.hc-home, .side', { timeout: 20_000 });
  await closeOverview(page);
}

/**
 * Phone (PhoneApp): open the Chat tab's conversation list (.ph-convs). Since run-200960 a tap on
 * Chat opens a conversation (the Coordinator's, or the one opened last) and a second tap on Chat
 * shows the list, which then stays (with no Coordinator the first tap already shows it). Works from
 * any tab and when the list is already showing. Returns the list's locator.
 */
export async function openChatList(page, { timeout = 20_000 } = {}) {
  const tab = page.locator('.ph-tabs [data-tab="chat"]');
  const list = page.locator('.ph-convs');
  if ((await tab.getAttribute('aria-selected')) !== 'true') {
    await tab.click();
    await page.locator('.ph-chat, .ph-convs').first().waitFor({ timeout });
  }
  // Tap again even when the list shows: until Chat is tapped on its own tab the list can still turn
  // into the Coordinator's conversation once the Coordinator arrives in the snapshot.
  await tab.click();
  await list.waitFor({ timeout });
  return list;
}
