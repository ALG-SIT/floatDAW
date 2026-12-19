import { expect, test } from "@playwright/test";

// Real production React components with deterministic display data, not a live AI response.
for (const width of [320, 760]) {
  test(`shared Partner response shows one live line at ${width}px`, async ({ page }, testInfo) => {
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
    // While work is in motion: the prose, plus exactly one line naming the current step.
    const live = page.locator(".partner-activity-live");
    await expect(live).toHaveCount(1);
    await expect(live).toHaveText("プロジェクトを確認中…");
    await expect(page.locator(".partner-activity-list, .partner-activity-thinking-toggle, [data-testid=partner-thinking]")).toHaveCount(0);
    await expect(page.locator(".partner-activity")).not.toContainText("構成と音源を確認します");
    const overflow = () => page.locator(".partner-activity > *").evaluateAll(nodes => nodes.some(node => node.scrollWidth > node.clientWidth));
    expect(await overflow()).toBe(false);
    await page.screenshot({ path: testInfo.outputPath('streaming-' + width + '.png'), fullPage: true });
    // Once nothing runs the line is gone and only the reply remains.
    await page.evaluate(() => (window as unknown as { draw: (streaming: boolean) => void }).draw(false));
    await expect(live).toHaveCount(0);
    await expect(page.locator(".partner-activity-narration")).toHaveCount(2);
    await expect(page.locator(".partner-activity")).toContainText("変更は行っていません。");
    expect(await overflow()).toBe(false);
    await page.screenshot({ path: testInfo.outputPath('settled-' + width + '.png'), fullPage: true });
  });
}
