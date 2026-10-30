// Opt-in: checks real frontend editor actions against a native exhibition worker.
import { chromium, expect } from '@playwright/test';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
const base=process.argv[2];
if(!base)throw Error('Supply the running native exhibition origin');
const out=resolve('../../tmp/exhibition-window-accept');await mkdir(out,{recursive:true});
const browser=await chromium.launch({headless:true,args:['--use-angle=swiftshader','--enable-unsafe-swiftshader']});
const page=await browser.newPage({viewport:{width:1920,height:1080}});
const errors=[];page.on('pageerror',e=>errors.push(e.message));
const reports=[];
let success=false;
try {
 await page.goto(base+'/exhibition');
 await expect(page.locator('#begin')).toBeEnabled();
 if(await page.locator('#view-existing').isVisible()) await page.locator('#view-existing').click();
 else await page.locator('#open-demo').click();
 const frame=page.frameLocator('#daw');await expect(frame.locator('.app-shell')).toBeVisible({timeout:60000});
 for(const plugin of ['Massive X','Float EQ']){
   console.log('locating editor',plugin,await frame.locator('.mixer-strips .channel-strip').first().locator('.plugin-insert-name').allTextContents());
   const button=plugin==='Massive X'
     ? frame.locator('.mixer-strips .channel-strip').first().getByRole('button',{name:'別ウィンドウで開く: '+plugin,exact:true})
     : frame.locator('.browser-pane').getByRole('button',{name:plugin+' のエディタを開く',exact:true});
   const [r]=await Promise.all([
     page.waitForResponse(r=>r.url().endsWith('/invoke/open_plugin_editor')),
     button.click(),
   ]);
   const body=await r.json();expect(r.ok()).toBe(true);
   const opened=body.result??body;expect(opened.kind).toBe(plugin==='Massive X'?'native':'generic');
   reports.push({plugin,...opened});console.log(JSON.stringify({plugin,...opened}));
   if(plugin==='Massive X'){
     const p=await page.request.post(base+'/exhibition/backend/invoke/query_state',{headers:{Origin:base},data:{}});const v=await p.json();const state=v.result??v;
     const effect=state.tracks[0].effects.find(e=>e.plugin_id.backend==='vst3');
     await page.request.post(base+'/exhibition/backend/invoke/close_plugin_editor',{headers:{Origin:base},data:{instance_id:effect.id}});
   }
 }
 expect(errors).toEqual([]);
 expect(reports).toHaveLength(2); success=true;
 await page.screenshot({path:out+'/workspace.png'});
} catch(error) {await page.screenshot({path:out+'/failure.png'});throw error;}
finally {await writeFile(out+'/report.json',JSON.stringify({success,reports,errors},null,2));await browser.close();}
