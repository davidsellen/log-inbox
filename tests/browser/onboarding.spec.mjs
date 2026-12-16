import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
const origin = "http://daily.log-inbox.test";
const read = name => readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");
const html = await read("daily.html");
const files = Object.fromEntries(await Promise.all(["daily.js","daily-navigation.js","daily-helpers.js","daily-recap.js","quick-add.js","daily-references.js","daily-kb.js","daily-settings.js","daily-generation.js","daily-history.js","daily-dashboard.js","daily-rail.js","shell.js","shell.css","daily.css"].map(async name => [name,await read(name)])));
const profile = { id:"fixture", timezone:"Europe/Stockholm", daily_root:"Work Log", daily_pattern:"{date}.md", root_binding:"binding", updated_at:"2026-12-15T10:00:00Z" };
async function fixture(page, { existing=false, mismatch=false, locked=false, signedOut=false }={}) {
  let authenticated = !signedOut;
  const state = { profile:existing?{...profile}:null, failSave:false, loseSaveResponse:false, failReports:false, report:null, requests:[] };
  await page.route(`${origin}/**`, async route => {
    const req=route.request(), p=new URL(req.url()).pathname, method=req.method();
    const body=req.postData()?req.postDataJSON():null;
    state.requests.push({p,method,body});
    const ok=json=>route.fulfill({json});
    if(p==="/"||p==="/settings") return route.fulfill({contentType:"text/html",body:html});
    if(p.startsWith("/assets/")) return route.fulfill({contentType:p.endsWith("css")?"text/css":"text/javascript",body:files[p.slice(8)]||""});
    if(p==="/api/v2/auth/login") { authenticated=true; return ok({csrf_token:"csrf"}); }
    if(p==="/api/v2/auth/session") return !authenticated?route.fulfill({status:401,json:{error:"Sign in"}}):ok({csrf_token:locked?null:"csrf"});
    if(p==="/api/v2/settings/workspace"&&method==="GET") return ok({active_profile:state.profile,binding_matches:Boolean(state.profile)&&!mismatch,workspace_path:"/workspace"});
    if(p.endsWith("/workspace/preview")) return ok({settings:body,preview_digest:"digest",destination_example:"Work Log/day.md"});
    if(p==="/api/v2/settings/workspace"&&method==="PUT") {
      if(state.failSave) return route.fulfill({status:503,json:{error:"Service unavailable"}});
      state.profile={...profile,...body.settings};
      if(state.loseSaveResponse) return route.abort("failed");
      return ok({active_profile:state.profile});
    }
    if(p==="/api/v2/settings/agent-connections") {
      if(state.failReports) return route.fulfill({status:503,json:{error:"Unavailable"}});
      return ok({latest_report:state.report,addresses:[{url:"http://127.0.0.1:8787"}],agents:[{id:"codex",label:"Codex",last_seen:state.report,steps:[{title:"Add Log Inbox to Codex",note:"Use your existing credential.",code:"codex mcp add log-inbox --url {{INGEST_URL}}/mcp --bearer-token-env-var LOG_INBOX_API_KEY"}]}]});
    }
    if(p==="/api/v2/settings/agent-guidance") return ok({fields:[],available_fields:[],coverage:[],sample_size:0,producers:[]});
    if(p==="/api/v2/settings/automation") return ok({saved:false,settings:{enabled:false,generation_time:"00:15",catch_up_days:7,raw_retention_days:30,audit_retention_days:365,recovery_retention_days:30},recent_runs:[]});
    if(p==="/api/v2/migration/cutover") return ok({cutover_status:"completed",items:[],blockers:[],warnings:[]});
    if(p==="/api/v2/daily/overview") return ok({today:"2026-12-15",timezone:"Europe/Stockholm",days:[],intake:{today_count:0,sources:[]}});
    if(/^\/api\/v2\/daily\/\d/.test(p)) return ok({local_date:p.split("/")[4],workspace_id:"fixture",timezone:"Europe/Stockholm",day:{generation_status:"not_started"},automated_evidence:{events:state.report?[state.report]:[],returned_count:state.report?1:0},manual_entries:[],current_revision:null,new_evidence_count:0});
    if(p==="/api/v2/settings/generation") return ok({connections:[],default:null});
    if(p.includes("/daily-months/")) return ok({days:[]});
    if(p==="/api/v2/activity/latest") return ok({latest_received_at:state.report?.received_at||null});
    return ok({});
  });
  return state;
}
const guide = page=>page.locator("#first-run-guide");
async function confirm(page) { await guide(page).getByRole("button",{name:"Confirm local setup"}).click(); await expect(guide(page)).toContainText("Let your agent bring the activity."); }
test("new install explicitly previews/saves local profile, keeps sync off and resumes skipped guide", async ({page})=>{
  const state=await fixture(page); await page.goto(origin);
  await expect(guide(page)).toContainText("Your day starts here.");
  expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(0);
  await guide(page).getByRole("button",{name:"Skip guide"}).click();
  await expect(guide(page)).toBeHidden(); expect(state.profile).toBeNull();
  await page.locator("#resume-first-run").click();
  await page.locator("#onboarding-timezone").fill("UTC"); await confirm(page);
  const saves=state.requests.filter(x=>x.method==="PUT"); expect(saves).toHaveLength(1);
  expect(saves[0].body).toMatchObject({settings:{timezone:"UTC",markdown_sync_enabled:false},expected_profile_id:null,preview_digest:"digest"});
  await guide(page).getByRole("button",{name:"Explore with an example"}).click();
  await expect(page.locator("#onboarding-page h1")).toHaveText("Daily");
  await guide(page).getByRole("button",{name:"Open in Space example"}).click();
  await expect(page.locator("#onboarding-page h1")).toHaveText("Space");
  await guide(page).getByRole("button",{name:"Skip guide"}).click();
  await page.locator("#resume-first-run").click();
  await expect(page.locator("#onboarding-page h1")).toHaveText("Space");
  await guide(page).getByRole("button",{name:"Try a first draft"}).click();
  await guide(page).getByRole("button",{name:"Create example draft",exact:true}).click();
  await expect(guide(page)).toContainText("Nothing saved or copied");
  expect(state.requests.filter(x=>x.method!=="GET"&&x.p!=="/api/v2/settings/workspace/preview"&&x.p!=="/api/v2/settings/workspace")).toHaveLength(0);
  await guide(page).getByRole("button",{name:"Finish guide"}).click();
  await page.goto(`${origin}/settings?section=sync`); await expect(page.locator("#sync-status")).toHaveText("Off");
});
test("save and report failures keep choices, retry works and real report opens its event day",async({page})=>{
 const state=await fixture(page);state.failSave=true;await page.goto(origin);await page.locator("#onboarding-timezone").fill("Europe/Paris");
 await guide(page).getByRole("button",{name:"Confirm local setup"}).click();await expect(guide(page)).toContainText("Couldn’t save local setup");await expect(page.locator("#onboarding-timezone")).toHaveValue("Europe/Paris");
 state.failSave=false;await confirm(page);state.failReports=true;
 await guide(page).getByRole("button",{name:"Check for reports",exact:true}).click();await expect(guide(page)).toContainText("Couldn’t check for reports");
 state.failReports=false;state.report={id:"real-event",source:"codex/fixture",received_at:"2026-12-15T10:00:00Z",timestamp:"2026-12-13T10:00:00Z",message:"Real fixture report."};
 await guide(page).getByRole("button",{name:"Check for reports",exact:true}).click();await expect(guide(page)).toContainText("Source · codex/fixture");
 await guide(page).getByRole("button",{name:"See the day"}).click();await expect(page.locator("#day")).toHaveValue("2026-12-13");await expect(guide(page)).toContainText("actual report");
});
for(const kind of ["existing","mismatch","locked","signedOut"])test(`${kind} installation retains existing readiness and permissions`,async({page})=>{
 const state=await fixture(page,{existing:kind!=="signedOut",mismatch:kind==="mismatch",locked:kind==="locked",signedOut:kind==="signedOut"});await page.goto(origin);
 await expect(guide(page)).toBeHidden();expect(state.requests.filter(x=>x.method!=="GET")).toHaveLength(0);
 if(kind==="mismatch")await expect(page.locator("#settings-form")).toBeVisible();
});

test("local profile explicitly enables Markdown with unchanged destination after preview",async({page})=>{
 const state=await fixture(page);await page.goto(origin);await confirm(page);
 await page.goto(`${origin}/settings?section=sync`);await page.locator("#sync-turn-on").click();
 await page.getByRole("button",{name:"Preview destination",exact:true}).click();
 await expect(page.locator("#save-settings")).toBeEnabled();await page.locator("#save-settings").click();
 await expect(page.locator("#sync-status")).toHaveText("On");
 expect(state.requests.filter(x=>x.method==="PUT").at(-1).body.settings.markdown_sync_enabled).toBe(true);
});
test("mobile guide has no horizontal overflow and keeps all page links",async({page})=>{
 await page.setViewportSize({width:390,height:844});await fixture(page);await page.goto(origin);await expect(guide(page)).toBeVisible();
 await expect(page.getByRole("navigation",{name:"Pages"}).getByRole("link")).toHaveCount(3);
 expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBe(390);
});

test("local-only Daily keeps model failure fallback and Copy draft without Markdown writes",async({page})=>{
 const state=await fixture(page,{existing:true});state.profile.markdown_sync_enabled=false;
 const data={local_date:"2026-12-15",timezone:"Europe/Stockholm",workspace_id:"fixture",day:{generation_status:"failed"},manual_entries:[],automated_evidence:{events:[{id:"report",source:"codex/fixture",timestamp:"2026-12-15T10:00:00Z",message:"Focused tests passed. Browser checks pending."}],returned_count:1},current_revision:null,new_evidence_count:0,generation_attempt:{id:"attempt",state:"failed",stage:"complete",error:"Model unavailable",started_at:"2026-12-15T09:00:00Z"}};
 await page.route("**/api/v2/daily/2026-12-15",route=>route.fulfill({json:data}));
 let created=0;
 await page.route("**/api/v2/daily/2026-12-15/activity-record",route=>{
  created++;data.current_revision={id:"revision",revision_number:1,origin:"structured_edit",content:{schema_version:2,manual_entry_ids:[],open_questions:[],workstreams:[{id:"task",title:"Search",evidence_event_ids:["report"],activity:[{text:"Focused tests passed. Browser checks pending.",evidence_event_ids:["report"]}]}]}};data.preview_markdown="Activity list · Focused tests passed. Browser checks pending.";
  return route.fulfill({status:201,json:data.current_revision});
 });
 await page.goto(origin);await page.getByRole("button",{name:"Use activity list",exact:true}).click();expect(created).toBe(1);
 await page.evaluate(()=>Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:async text=>{window.copied=text;}}}));
 await page.getByRole("button",{name:"Copy summary",exact:true}).click();await expect.poll(()=>page.evaluate(()=>window.copied)).toBe(data.preview_markdown);
 await expect(page.locator("#review-apply")).toBeHidden();expect(state.requests.filter(x=>x.p.endsWith("/apply")||x.p.includes("generation/models"))).toHaveLength(0);
});

test("guide remains usable when browser preference storage is unavailable",async({page})=>{
 await page.addInitScript(()=>{Object.defineProperty(window,"localStorage",{get(){throw new DOMException("Unavailable","SecurityError");}});});
 await fixture(page);await page.goto(origin);await expect(guide(page)).toContainText("Your day starts here.");await confirm(page);
 await guide(page).getByRole("button",{name:"Skip guide"}).click();await page.locator("#resume-first-run").click();await expect(guide(page)).toContainText("Let your agent bring the activity.");
});

test("signing in before Settings does not initialize onboarding for an established profile",async({page})=>{
 await fixture(page,{existing:true,signedOut:true});await page.goto(origin);
 await page.getByLabel("Owner secret").fill("fixture owner secret");await page.getByRole("button",{name:"Sign in",exact:true}).click();
 await page.locator("header").getByRole("link",{name:"Settings",exact:true}).click();
 await expect(guide(page)).toBeHidden();await expect(page.locator("#agent-connect")).toBeVisible();await expect(page.locator("#settings-agents-title")).toBeVisible();
});

for (const endpoint of ["/api/v2/settings/automation", "/api/v2/settings/agent-connections", "/api/v2/daily/2026-12-15"]) test(`saved local setup recovers a failed ${endpoint} read without another save`, async ({page})=>{
 const state=await fixture(page);
 state.report={id:"received-report",source:"codex/fixture",received_at:"2026-12-15T10:00:00Z",timestamp:"2026-12-15T10:00:00Z",message:"Setup recovery fixture report."};
 let unavailable=true;
 await page.route(`${origin}${endpoint}`, route=>unavailable?route.fulfill({status:503,json:{error:"Temporary setup read failure"}}):route.fallback());
 await page.goto(origin);
 await guide(page).getByRole("button",{name:"Confirm local setup",exact:true}).click();
 await expect(guide(page).getByRole("alert")).toContainText("Local setup is saved, but couldn’t finish loading");
 expect(state.profile.markdown_sync_enabled).toBe(false);
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
 await guide(page).getByRole("button",{name:"Skip guide",exact:true}).click();
 await page.locator("header").getByRole("link",{name:"Daily",exact:true}).click();
 await expect(page.locator("#local-setup-recovery")).toBeVisible();
 await page.locator("#local-setup-recovery").getByRole("button",{name:"Retry loading setup",exact:true}).click();
 await expect(page.locator("#local-setup-recovery")).toContainText("Local setup is saved, but couldn’t finish loading");
 await expect(page.locator("#local-setup-recovery").getByRole("button",{name:"Retry loading setup",exact:true})).toBeEnabled();
 unavailable=false;
 await page.locator("#local-setup-recovery").getByRole("button",{name:"Retry loading setup",exact:true}).click();
 await expect(page.locator("#local-setup-recovery")).toBeHidden();
 await expect(page.locator("#day")).toHaveValue("2026-12-15");
 await expect(page.locator("#activity-card")).toContainText("Setup recovery fixture report.");
 await page.locator("header").getByRole("link",{name:"Settings",exact:true}).click();
 await expect(page.locator("#agent-connect-steps")).toContainText("codex mcp add log-inbox");
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
 expect(state.requests.filter(x=>x.p.endsWith("/workspace/preview"))).toHaveLength(1);
});
test("lost committed save response verifies and reloads setup without another PUT",async({page})=>{
 const state=await fixture(page);state.loseSaveResponse=true;
 let profileUnavailable=true;
 await page.route(`${origin}/api/v2/settings/workspace`,route=>route.request().method()==="GET"&&state.profile&&profileUnavailable?route.fulfill({status:503,json:{error:"Profile read unavailable"}}):route.fallback());
 await page.goto(origin);await page.locator("#onboarding-timezone").fill("Europe/Paris");
 await guide(page).getByRole("button",{name:"Confirm local setup",exact:true}).click();
 await expect(guide(page).getByRole("alert")).toContainText("Couldn’t confirm whether local setup was saved");
 await expect(guide(page).getByRole("button",{name:"Confirm local setup",exact:true})).toBeDisabled();
 expect(state.profile.timezone).toBe("Europe/Paris");
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
 profileUnavailable=false;
 await guide(page).getByRole("button",{name:"Retry loading setup",exact:true}).click();
 await expect(guide(page)).toContainText("Let your agent bring the activity.");
 await expect(guide(page).getByRole("alert")).toHaveCount(0);
 await expect(page.locator("#agent-connect-steps")).toContainText("codex mcp add log-inbox");
 await page.locator("header").getByRole("link",{name:"Daily",exact:true}).click();
 await expect(page.locator("#day")).toHaveValue("2026-12-15");
 await expect(page.locator("#day-load-status")).toBeHidden();
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
 expect(state.requests.filter(x=>x.p.endsWith("/workspace/preview"))).toHaveLength(1);
});

for (const selection of ["selected", "deep-linked"]) test(`setup retry preserves a ${selection} non-today day and its browser history`,async({page})=>{
 await page.clock.setFixedTime(new Date("2026-12-15T12:00:00Z"));
 const state=await fixture(page);let unavailable=true;
 await page.route(`${origin}/api/v2/settings/automation`,route=>unavailable?route.fulfill({status:503,json:{error:"Temporary setup read failure"}}):route.fallback());
 await page.goto(selection==="deep-linked"?`${origin}/?date=2026-12-14`:origin);
 await guide(page).getByRole("button",{name:"Confirm local setup",exact:true}).click();
 await expect(guide(page).getByRole("alert")).toContainText("Local setup is saved, but couldn’t finish loading");
 await guide(page).getByRole("button",{name:"Skip guide",exact:true}).click();
 await page.locator("header").getByRole("link",{name:"Daily",exact:true}).click();
 if(selection==="selected")await page.locator("#previous-day").click();
 await expect(page.locator("#day")).toHaveValue("2026-12-14");
 const before={url:page.url(),history:await page.evaluate(()=>({length:history.length,state:history.state}))};
 expect(new URL(before.url).searchParams.get("date")).toBe("2026-12-14");
 unavailable=false;
 await page.locator("#local-setup-recovery").getByRole("button",{name:"Retry loading setup",exact:true}).click();
 await expect(page.locator("#local-setup-recovery")).toBeHidden();
 await expect(page.locator("#day")).toHaveValue("2026-12-14");
 await expect(page.locator("#day-title")).toContainText("14");
 expect(state.requests.filter(x=>/^\/api\/v2\/daily\/\d{4}-\d{2}-\d{2}$/.test(x.p)).at(-1).p).toBe("/api/v2/daily/2026-12-14");
 expect(page.url()).toBe(before.url);
 expect(await page.evaluate(()=>({length:history.length,state:history.state}))).toEqual(before.history);
 await page.goBack();expect(page.url()).not.toBe(before.url);
 await page.goForward();await expect(page).toHaveURL(before.url);
 await expect(page.locator("#day")).toHaveValue("2026-12-14");
 await expect(page.locator("#day-title")).toContainText("14");
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
});
test("setup retry preserves draft edits started while its reads are pending",async({page})=>{
 await page.clock.setFixedTime(new Date("2026-12-15T12:00:00Z"));
 const state=await fixture(page);let unavailable=true,releaseRead,enteredRead,dayLoads=0;
 const entered=new Promise(resolve=>{enteredRead=resolve;});
 await page.route(`${origin}/api/v2/settings/automation`,async route=>{
  if(unavailable)return route.fulfill({status:503,json:{error:"Temporary setup read failure"}});
  enteredRead();await new Promise(resolve=>{releaseRead=resolve;});return route.fallback();
 });
 await page.route(`${origin}/api/v2/daily/2026-12-14`,route=>{dayLoads++;return route.fulfill({json:{local_date:"2026-12-14",workspace_id:"fixture",timezone:"Europe/Stockholm",day:{generation_status:"ready"},automated_evidence:{events:[],returned_count:0},manual_entries:[],new_evidence_count:0,current_revision:{id:"revision",revision_number:1,origin:"structured_edit",content:{schema_version:1,manual_entry_ids:[],open_questions:[],workstreams:[{id:"work",title:"Search",evidence_event_ids:[],canonical_links:[],outcome:[{text:"Original draft",evidence_event_ids:[]}],decision:[],trade_off:[],validation:[],blocker:[],follow_up:[]}]}}}});});
 await page.goto(origin);await guide(page).getByRole("button",{name:"Confirm local setup",exact:true}).click();
 await expect(guide(page).getByRole("alert")).toContainText("Local setup is saved, but couldn’t finish loading");
 await guide(page).getByRole("button",{name:"Skip guide",exact:true}).click();
 await page.locator("header").getByRole("link",{name:"Daily",exact:true}).click();await page.locator("#previous-day").click();
 await expect(page.locator("#edit-draft")).toBeVisible();const url=page.url();
 const loads=dayLoads;expect(loads).toBe(1);
 unavailable=false;await page.locator("#local-setup-recovery").getByRole("button",{name:"Retry loading setup",exact:true}).click();await entered;
 await page.locator("#edit-draft").click();await page.getByLabel("Workstream 1 title").fill("My unsaved draft title");releaseRead();
 await expect(page.locator("#local-setup-recovery")).toContainText("Save or discard your Daily edits");
 await expect(page.getByLabel("Workstream 1 title")).toHaveValue("My unsaved draft title");
 expect(page.url()).toBe(url);await expect(page.locator("#day")).toHaveValue("2026-12-14");
 expect(dayLoads).toBe(loads);
 expect(state.requests.filter(x=>x.method==="PUT")).toHaveLength(1);
});

for (const transient of [false,true]) test(`confirmed timezone supplies today for automatic setup date${transient?' after a transient failure':''}`,async({page})=>{
 await page.clock.setFixedTime(new Date('2026-12-15T00:30:00Z'));await fixture(page);
 await page.route(`${origin}/api/v2/daily/overview`,r=>r.fulfill({json:{today:'2026-12-14',timezone:'America/Los_Angeles',days:[]}}));
 let unavailable=transient;await page.route(`${origin}/api/v2/settings/automation`,r=>unavailable?r.fulfill({status:503,json:{error:'Temporary failure'}}):r.fallback());
 await page.goto(origin);await page.locator('#onboarding-timezone').fill('America/Los_Angeles');await guide(page).getByRole('button',{name:'Confirm local setup',exact:true}).click();
 if(transient){await expect(guide(page).getByRole('alert')).toContainText('Local setup is saved');await guide(page).getByRole('button',{name:'Skip guide',exact:true}).click();await page.locator('header').getByRole('link',{name:'Daily',exact:true}).click();unavailable=false;await page.locator('#local-setup-recovery').getByRole('button',{name:'Retry loading setup',exact:true}).click();await expect(page.locator('#local-setup-recovery')).toBeHidden();}
 else {await expect(page.locator('#agent-connect-steps')).toContainText('codex mcp add');await page.locator('header').getByRole('link',{name:'Daily',exact:true}).click();}
 await expect(page.locator('#day')).toHaveValue('2026-12-14');await expect(page).toHaveURL(/date=2026-12-14/);expect(await page.evaluate(()=>history.state.route.date)).toBe('2026-12-14');
 if(!transient){await page.goBack();await page.goBack();await expect(page).toHaveURL(/date=2026-12-14/);await expect(page.locator('#day')).toHaveValue('2026-12-14');expect(await page.evaluate(()=>history.state.route.date)).toBe('2026-12-14');}
});
for(const choice of ['deep-link','UI'])test(`timezone retry preserves explicit same-as-browser date from ${choice}`,async({page})=>{
 await page.clock.setFixedTime(new Date('2026-12-15T00:30:00Z'));const state=await fixture(page);let unavailable=true;
 await page.route(`${origin}/api/v2/daily/overview`,r=>r.fulfill({json:{today:'2026-12-14',timezone:'America/Los_Angeles',days:[]}}));
 await page.route(`${origin}/api/v2/settings/automation`,r=>unavailable?r.fulfill({status:503,json:{error:'Temporary failure'}}):r.fallback());
 await page.goto(choice==='deep-link'?`${origin}/?date=2026-12-15`:origin);await page.locator('#onboarding-timezone').fill('America/Los_Angeles');await guide(page).getByRole('button',{name:'Confirm local setup',exact:true}).click();
 await expect(guide(page).getByRole('alert')).toContainText('Local setup is saved');await guide(page).getByRole('button',{name:'Skip guide',exact:true}).click();await page.locator('header').getByRole('link',{name:'Daily',exact:true}).click();
 if(choice==='UI'){await page.locator('#previous-day').click();await page.locator('#next-day').click();}
 const before=await page.evaluate(()=>({url:location.href,length:history.length,state:history.state}));
 unavailable=false;await page.locator('#local-setup-recovery').getByRole('button',{name:'Retry loading setup',exact:true}).click();await expect(page.locator('#local-setup-recovery')).toBeHidden();
 await expect(page.locator('#day')).toHaveValue('2026-12-15');expect(await page.evaluate(()=>({url:location.href,length:history.length,state:history.state}))).toEqual(before);
 await page.goBack();await page.goForward();await expect(page).toHaveURL(before.url);await expect(page.locator('#day')).toHaveValue('2026-12-15');expect(state.requests.filter(x=>x.method==='PUT')).toHaveLength(1);
 if(choice==='UI'){await page.goBack();await page.goBack();await expect(page).toHaveURL(/date=2026-12-14/);await expect(page.locator('#day')).toHaveValue('2026-12-14');await page.goForward();await page.goForward();await expect(page).toHaveURL(before.url);await expect(page.locator('#day')).toHaveValue('2026-12-15');}
});
for(const timing of ['before','during','during final read'])for(const [field,value] of [['setting-daily-root','My unsaved destination'],['setting-timezone','America/Los_Angeles'],['setting-daily-pattern','custom/{date}.md']])test(`setup retry protects ${field} edited ${timing} its reads`,async({page})=>{
 await page.clock.setFixedTime(new Date('2026-12-15T12:00:00Z'));const state=await fixture(page);let unavailable=true,hold=timing!=='before',release,entered;
 const waiting=new Promise(resolve=>{entered=resolve;});
 await page.route(`${origin}/api/v2/settings/automation`,async r=>{if(unavailable)return r.fulfill({status:503,json:{error:'Temporary failure'}});if(hold&&timing==='during'){entered();await new Promise(resolve=>{release=resolve;});}return r.fallback();});
 await page.route(`${origin}/api/v2/daily/2026-12-15`,async r=>{if(hold&&timing==='during final read'&&!unavailable){entered();await new Promise(resolve=>{release=resolve;});}return r.fallback();});
 await page.goto(origin);await guide(page).getByRole('button',{name:'Confirm local setup',exact:true}).click();await expect(guide(page).getByRole('alert')).toContainText('Local setup is saved');
 await page.locator('[data-settings-link="sync"]').click();await page.locator('#sync-turn-on').click();const original=await page.locator(`#${field}`).inputValue();
 if(timing==='before')await page.locator(`#${field}`).fill(value);
 await page.locator('[data-settings-link="agents"]').click();unavailable=false;await guide(page).getByRole('button',{name:'Retry loading setup',exact:true}).click();
 if(timing!=='before'){await waiting;await page.locator('[data-settings-link="sync"]').click();await page.locator(`#${field}`).fill(value);await page.locator('[data-settings-link="agents"]').click();hold=false;release();}
 await expect(guide(page).getByRole('alert')).toContainText('Save or discard your Settings edits');
 await page.locator('[data-settings-link="sync"]').click();await expect(page.locator(`#${field}`)).toHaveValue(value);
 await page.locator(`#${field}`).fill(original);await page.locator('[data-settings-link="agents"]').click();await guide(page).getByRole('button',{name:'Retry loading setup',exact:true}).click();
 await expect(guide(page).getByRole('alert')).toHaveCount(0);await expect(page.locator('#agent-connect-steps')).toContainText('codex mcp add');expect(state.requests.filter(x=>x.method==='PUT')).toHaveLength(1);
});
