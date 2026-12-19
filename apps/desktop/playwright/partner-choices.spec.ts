import { expect, test } from "@playwright/test";

// Real production React components with deterministic display data, not a live AI response.
for (const width of [330, 430]) {
  test(`ACP permission and effort choices fit at ${width}px`, async ({ page }, testInfo) => {
    page.on("pageerror", (error) => {
      throw error;
    });
    await page.setViewportSize({ width: width + 80, height: 900 });
    await page.route("**/partner-response-harness", (route) =>
      route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html><head><meta charset="utf-8"><style>body { min-width: 0 !important; }</style></head><body><div id="root"></div><script type="module">
      import RefreshRuntime from '/@react-refresh';
      RefreshRuntime.injectIntoGlobalHook(window);
      window.$RefreshReg$ = () => {};
      window.$RefreshSig$ = () => (type) => type;
      window.__vite_plugin_react_preamble_installed__ = true;
    </script><script type="module">
      import React from '/node_modules/.vite/deps/react.js';
      import ReactDOM from '/node_modules/.vite/deps/react-dom_client.js';
      import { I18nProvider } from '/src/i18n.tsx';
      import Panel from '/src/components/ExternalPartnerPanel.tsx';
      import '/src/styles.css'; import '/src/theme.css'; import '/src/partner-activity.css'; import '/src/acp.css';
      const root=ReactDOM.createRoot(document.getElementById('root'));
      const model={id:'model',category:'model',type:'select',currentValue:'gemini-4-neon-high',options:['low','medium','high','xhigh'].map(level=>({value:'gemini-4-neon-'+level,name:'Gemini Neon ('+level+')'}))};
      const mode={id:'mode',name:'Mode',category:'mode',type:'select',currentValue:'default',options:[{value:'default',name:'Default'},{value:'auto_edit',name:'Auto Edit'},{value:'yolo',name:'YOLO'}]};
      const session={sessionId:'s',configOptions:[model,mode]};
      const events=[{type:'update',update:{sessionUpdate:'user_message_chunk',content:{type:'text',text:'プロジェクトの構成を確認して'}}},
        {type:'update',update:{sessionUpdate:'tool_call',toolCallId:'a',title:'フォルダーを確認',status:'in_progress',content:[{type:'content',content:{type:'text',text:'project.json\\nmedia/\\nexports/'}}]}},
        {type:'permission',request_id:'p',tool:{kind:'execute',title:'ls -la',rawInput:{CommandLine:'ls -la',Cwd:'workspace'}},options:[{kind:'allow_once',optionId:'allow',name:'Allow'},{kind:'allow_always',optionId:'always',name:'Always'},{kind:'reject_once',optionId:'deny',name:'Deny'}]}];
      window.__TAURI_INTERNALS__={invoke:async(cmd,{request}={})=>{
        if(!request) return {};
        if(request.action==='connect') return {connection:'c',initialize:{},session};
        if(request.action==='poll') return {connected:true,events:events.splice(0)};
        if(request.action==='set_config') mode.currentValue=request.value;
        if(request.action==='set_model') model.currentValue=request.value;
        return session;
      }};
      root.render(React.createElement(I18nProvider,{initialLanguage:'ja'},React.createElement('section',{className:'partner-panel partner-panel-acp',style:{width:'${width}px',height:'760px',background:'var(--surface-2)'}},React.createElement('strong',null,'Antigravity'),React.createElement(Panel,{active:true,agent:'antigravity',onBusy:()=>{},onNewConversation:()=>{}}))));
    </script></body></html>`,
      }),
    );
    await page.goto("/partner-response-harness");
    const panel = page.locator(".partner-panel");
    await page.locator(".acp-onboarding button").click();
    await expect(panel.locator(".acp-permission")).toContainText("ls -la");
    const pill = panel.getByRole("button", { name: "モデルを切り替え", exact: true });
    for (const theme of ["light", "dark"]) {
      await page.evaluate((theme) => (document.documentElement.dataset.theme = theme), theme);
      const capture = async (state: string) =>
        panel.screenshot({
          path: process.env.PANEL_SHOTS
            ? `${process.env.PANEL_SHOTS}/${theme}-${width}-${state}.png`
            : testInfo.outputPath(`${theme}-${state}.png`),
        });
      await capture("permission");
      await pill.click();
      await panel.getByRole("button", { name: "特高", exact: true }).click();
      await panel.getByRole("button", { name: "すべて自動" }).click();
      await expect(pill).toContainText("特高すべて自動");
      expect(
        await pill.locator("small").evaluateAll((nodes) => nodes.every((node) => node.scrollWidth <= node.clientWidth)),
      ).toBe(true);
      await capture("menu");
      const geometry = await panel.evaluate((el) =>
        [".partner-model-trigger", ".acp-send", ".partner-model-popover"].map((selector) => {
          const node = el.querySelector(selector)!;
          const box = node.getBoundingClientRect();
          return [box.x, box.width, box.y + box.height / 2, node.scrollWidth - node.clientWidth];
        }),
      );
      console.log(width, theme, JSON.stringify(geometry));
      expect(geometry[0][2]).toBeCloseTo(geometry[1][2]);
      expect(geometry[2][3]).toBeLessThanOrEqual(1);
      await page.keyboard.press("Escape");
    }
    await panel.getByRole("button", { name: "今回だけ許可" }).click();
    await expect(panel.getByRole("button", { name: "今回だけ許可" })).toHaveCount(0);
    await expect(panel.getByText("今回だけ許可しました")).toHaveCount(0);
  });
}
