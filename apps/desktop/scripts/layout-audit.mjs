#!/usr/bin/env node
// Audit a running real floatctl project: node scripts/layout-audit.mjs PROJECT OUTPUT [PORT]
import { chromium } from '@playwright/test';
import { readFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
const [project, out, port = '1438'] = process.argv.slice(2);
if (!project || !out) throw Error('Expected running PROJECT and OUTPUT directory');
const discovery = JSON.parse(readFileSync(join(project, '.floatdaw/automation.json'), 'utf8'));
if (!discovery.http_url || !discovery.token) throw Error('Real backend discovery required');
mkdirSync(out, {recursive:true});
const server = spawn(process.execPath, ['node_modules/vite/bin/vite.js','--host','127.0.0.1','--port',port,'--strictPort'], {env:{...process.env,VITE_FLOAT_REMOTE_BACKEND:discovery.http_url,VITE_FLOAT_REMOTE_TOKEN:discovery.token},stdio:'inherit'});
const url = `http://127.0.0.1:${port}`;
const results = [];
let browser;
try {
  for (let i=0;i<80;i++) { try { if ((await fetch(url)).ok) break; } catch {} if (server.exitCode !== null) throw Error('Vite exited'); await new Promise(r=>setTimeout(r,250)); }
  browser = await chromium.launch({args:['--use-angle=swiftshader','--use-gl=angle','--enable-unsafe-swiftshader','--enable-webgl']});
  for (const [width,height] of [[1280,800],[1440,900],[1920,1080]]) {
    const ctx = await browser.newContext({viewport:{width,height}}); const p = await ctx.newPage(); p.setDefaultTimeout(4000);
    await p.goto(url); await p.waitForSelector('.app-shell',{timeout:60000});
    const settings = async () => { await p.getByRole('button',{name:'Commands',exact:true}).click(); const box=p.getByTestId('command-palette').getByRole('combobox'); await box.fill('Settings'); await box.press('Enter'); await p.locator('#settings-theme').waitFor(); };
    for (const theme of ['dark','light']) {
      await settings(); await p.locator('#settings-theme').selectOption(theme); await p.waitForFunction(t=>document.documentElement.dataset.theme===t,theme); await p.keyboard.press('Escape');
      const shot = async name => { await p.waitForTimeout(250); const findings=await p.evaluate(() => {
        const vis=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.visibility!=='hidden'&&s.display!=='none'&&r.bottom>0&&r.right>0&&r.top<innerHeight&&r.left<innerWidth};
        const els=[...document.querySelectorAll('body *')].filter(vis); const clipped=els.filter(e=>e.scrollWidth>e.clientWidth+1&&getComputedStyle(e).overflowX==='hidden'&&!e.closest('[title]')).map(e=>({tag:e.tagName,cls:String(e.className).slice(0,100),text:e.textContent?.trim().slice(0,80)}));
        const tiny=els.filter(e=>[...e.childNodes].some(n=>n.nodeType===3&&n.textContent.trim())&&parseFloat(getComputedStyle(e).fontSize)<10).map(e=>({tag:e.tagName,cls:String(e.className).slice(0,100),text:e.textContent.trim().slice(0,80),size:getComputedStyle(e).fontSize}));
        const controls=els.filter(e=>e.matches('button,input,select,a,[role=button]')); const overlap=[]; for(let i=0;i<controls.length;i++) for(let j=i+1;j<controls.length;j++){const a=controls[i],b=controls[j]; if(a.contains(b)||b.contains(a))continue;const x=a.getBoundingClientRect(),y=b.getBoundingClientRect();if(Math.min(x.right,y.right)-Math.max(x.left,y.left)>2&&Math.min(x.bottom,y.bottom)-Math.max(x.top,y.top)>2)overlap.push([a.outerHTML.slice(0,150),b.outerHTML.slice(0,150)]);} return {clipped,tiny,overlap}; });
        await p.screenshot({path:join(out,`${name}-${width}x${height}-${theme}.png`)}); results.push({width,height,theme,name,...findings}); writeFileSync(join(out,'findings.json'),JSON.stringify(results,null,2)); };
      const step=async(name,fn)=>{try{await fn(); await shot(name);}catch(e){results.push({width,height,theme,name,error:e.message}); writeFileSync(join(out,'findings.json'),JSON.stringify(results,null,2)); console.error(name,e.message.split('\n')[0]);}};
      await step('arrangement',async()=>{if (!await p.locator('.automation-lane').count()) await p.locator('.track-header button[data-testid="automation-toggle"]').first().click(); if (!await p.locator('.automation-lane').count()) { await p.locator('.automation-picker-trigger').first().click(); await p.locator('.automation-target-picker select').selectOption('native:fader'); } await p.locator('.automation-lane').first().waitFor();});
      await step('mixer',async()=>p.getByRole('tab',{name:'Mixer',exact:true}).first().click());
      await step('inspector',async()=>{await p.locator('.track-header-title').first().click();});
      await step('piano-roll',async()=>{const c=p.locator('[data-clip-id]').first(); await c.click(); await p.getByRole('tab',{name:'Piano Roll',exact:true}).first().click();});
      await step('track-menu',async()=>p.locator('.track-header-title').first().click({button:'right'})); await p.keyboard.press('Escape');
      await step('settings',settings); await p.keyboard.press('Escape');
    }
    await ctx.close();
  }
} finally { if(browser) await browser.close(); server.kill(); writeFileSync(join(out,'findings.json'),JSON.stringify(results,null,2)); }
if (results.some(result => result.error)) process.exitCode = 1;
