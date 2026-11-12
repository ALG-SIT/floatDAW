import { expect, test } from "@playwright/test";

// Real production React components with deterministic display data, not a live AI response.
for (const width of [320, 760]) {
  test(`shared Partner response stays connected at ${width}px`, async ({ page }, testInfo) => {
    page.on("pageerror", error => { throw error; });
    await page.setViewportSize({ width: width + 80, height: 900 });
    await page.route("**/partner-response-harness", route => route.fulfill({ contentType: "text/html", body: `<!doctype html><html><head><meta charset="utf-8"><style>body { min-width: 0 !important; }</style></head><body><div id="root"></div><script type="module">
      import RefreshRuntime from '/@react-refresh';
      RefreshRuntime.injectIntoGlobalHook(window);
      window.$RefreshReg$ = () => {};
      window.$RefreshSig$ = () => (type) => type;
      window.__vite_plugin_react_preamble_installed__ = true;
    </script><script type="module">
      import React from '/node_modules/.vite/deps/react.js';
      import ReactDOM from '/node_modules/.vite/deps/react-dom_client.js';
      import { I18nProvider } from '/src/i18n.tsx';
      import { PartnerResponse } from '/src/components/PartnerResponse.tsx';
      import '/src/styles.css'; import '/src/theme.css'; import '/src/partner-activity.css'; import '/src/acp.css';
      const root = ReactDOM.createRoot(document.getElementById('root'));
      window.draw = (streaming) => root.render(React.createElement(I18nProvider, {initialLanguage:'ja'},
        React.createElement('section', {className:'partner-panel', style:{width:'${width}px', padding:'16px'}},
          React.createElement('article', {className:'acp-message acp-message-text'},
            React.createElement('div', null, React.createElement(PartnerResponse, {streaming,
              text: '**確認結果**\\n\\n変更は行っていません。'+ '長いメッセージを狭い幅でも読みやすく表示します。'.repeat(18),
              activity:{requestId:'fixture', stage: streaming?'working':'finished', entries:[
                {kind:'thinking',id:'think',turn:1,text:'構成と音源を確認します。'.repeat(35),streaming},
                {kind:'narration',id:'narration',turn:1,text:'プロジェクトを読み取り、変更せずに確認します。',streaming:false},
                {kind:'step',id:'read',stepId:'read',tool:'project_summary',status:streaming?'running':'ok'}
              ]}
            }))))));
      window.draw(true);
    </script></body></html>` }));
    await page.goto("/partner-response-harness");
    const list = page.locator(".partner-activity-list");
    await expect(list.locator(":scope > li")).toHaveCount(4);
    const toggle = page.locator(".partner-activity-thinking-toggle");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(toggle.locator('svg[data-icon="chevronDown"]')).toHaveCount(1);
    // Each working segment owns a line to the next one; the closing answer leaves the rail and starts at the message edge.
    const lines = await list.locator(":scope > li").evaluateAll(nodes => nodes.map(node => {
      const line = getComputedStyle(node, "::before");
      return { content: line.content, border: parseFloat(line.borderLeftWidth), bottom: parseFloat(line.bottom),
        top: parseFloat(line.top), y: node.getBoundingClientRect().y, height: node.getBoundingClientRect().height, overflow: node.scrollWidth > node.clientWidth };
    }));
    for (const line of lines.slice(0, -2)) {
      expect(line.content).not.toBe("none");
      expect(line.border).toBe(1);
      expect(line.bottom).toBeLessThanOrEqual(0);
    }
    expect(lines.at(-2)!.content).toBe("none");
    const edges = await list.evaluate(node => ({ list: node.getBoundingClientRect().x, answer: parseFloat(getComputedStyle(node.lastElementChild!).paddingLeft) }));
    expect(edges.answer).toBe(0);
    for (let index = 0; index < lines.length - 2; index++) {
      const line = lines[index];
      const next = lines[index + 1];
      expect(line.y + line.height - line.bottom).toBeCloseTo(next.y + next.top, 1);
    }
    expect(lines.some(line => line.overflow)).toBe(false);
    await page.screenshot({ path: testInfo.outputPath('streaming-' + width + '.png'), fullPage: true });
    await page.evaluate(() => (window as unknown as { draw: (streaming: boolean) => void }).draw(false));
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator('[data-testid="partner-thinking"]')).toHaveCount(0);
    const rotation = () => toggle.locator(".partner-activity-chevron").evaluate(el => getComputedStyle(el).transform);
    // aria-expanded updates before the 120ms transform transition settles.
    await expect.poll(rotation).toBe("matrix(0, -1, 1, 0, 0, 0)");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator('[data-testid="partner-thinking"]')).toBeVisible();
    await expect.poll(rotation).toBe("matrix(1, 0, 0, 1, 0, 0)");
    await page.screenshot({ path: testInfo.outputPath('settled-open-' + width + '.png'), fullPage: true });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator('[data-testid="partner-thinking"]')).toHaveCount(0);
    await expect.poll(rotation).toBe("matrix(0, -1, 1, 0, 0, 0)");
    await page.screenshot({ path: testInfo.outputPath('settled-closed-' + width + '.png'), fullPage: true });
  });
}
