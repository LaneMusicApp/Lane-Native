// Offline comparison only: compiled renderer and preload, synthetic IPC and data.
const { app, BrowserWindow, ipcMain, session } = require("electron");
const fs = require("node:fs");
const path = require("node:path");
const { ELECTRON_ROOT: root, AUDIT_OUT: out, SIZE, PAGE, COUNT } = process.env;
const [width, height] = SIZE.split("x").map(Number);
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const user = { id: "fixture", username: "fixture", displayName: "Fixture Listener" };
ipcMain.on("auth:get-session", event => {
  event.returnValue = { user, accessToken: "fixture", refreshToken: "fixture" };
});
ipcMain.on("youtube-auth:get-session", event => { event.returnValue = null; });
ipcMain.handle("signer:sign-request", () => ({signature:"fixture", nonce:"fixture"}));
for (const channel of ["window:is-maximized","window:is-fullscreen","connect:subscribe","youtube-auth:set-session"]) {
  ipcMain.handle(channel, () => false);
}
ipcMain.handle("storage:get-cache-stats", () => ({}));
app.whenReady().then(async () => {
  const covers = Array.from({length:25}, (_,i) => "data:image/png;base64," +
    fs.readFileSync(path.join(__dirname, `../oryva-ui/assets/visible-covers/cover-${i}.png`)).toString("base64"));
  session.defaultSession.webRequest.onBeforeRequest({urls:["http://*/*","https://*/*","wss://*/*"]},
    ({url}, done) => {
      const cover = /^https:\/\/example\.invalid\/fixture-cover-(\d+)\.png$/.exec(url);
      done(cover ? {redirectURL:covers[Number(cover[1])]} : {cancel:true});
    });
  const win = new BrowserWindow({width,height,frame:false,useContentSize:true,
    webPreferences:{preload:path.join(root,"dist-electron/preload.cjs")}});
  const web = win.webContents;
  web.on("console-message", (event, level, message) => console.log(String(event.message ?? message).slice(0,160)));
  await win.loadURL("about:blank");
  const js = code => web.executeJavaScript(code);
  web.debugger.attach("1.3");
  await web.debugger.sendCommand("Page.enable");
  await web.debugger.sendCommand("Page.addScriptToEvaluateOnNewDocument",{source:`
    localStorage.setItem("oryva_theme_preset", "amoled");
    const user = ${JSON.stringify(user)};
    const items = Array.from({length:${Number(COUNT)}}, (_,i) => ({
      track: {id:"fixture-"+String(i+1).padStart(4,"0"),title:i?"Fixture Track "+String(i+1).padStart(4,"0"):"Окей — synthetic test track",
        artists:"Fixture Artist "+(i%60+1),artistId:"fixture-artist-"+i%60,
        coverUrl:"https://example.invalid/fixture-cover-"+i%25+".png",durationMs:120000+i%13*10000,playCount:i*17%173},
      likedAt:new Date(1000*(i+1)).toISOString()}));
    window.fetch=async input=>{
      const url=String(input.url||input).split("?")[0];
      const value=url.endsWith("/library/tracks")?{items,nextCursor:null}:url.endsWith("/me")?user:
        {items:[],tracks:[],artists:[],albums:[],playlists:[],nextCursor:null};
      return Response.json(value);
    };
  `});
  console.log("Loading renderer");
  await win.loadFile(path.join(root,"dist/index.html"));
  const ready = async condition => {
    for (let attempt=0;attempt<80;attempt++) {
      if (await js(condition)) return;
      await wait(100);
    }
    throw Error(`Unsettled page: ${condition}`);
  };
  await ready(`document.body.innerText.replace(/[, ]/g,"").includes("${Number(COUNT)}songs")`);
  await wait(900);
  console.log("paint", await js('performance.getEntriesByType("paint").map(e=>[e.name,e.startTime])'));
  const player = ["mini","fullscreen","queue"].includes(PAGE);
  if (PAGE !== "home") {
    const clicked=await js(`(()=>{const e=Array.from(document.querySelectorAll('button,[role=button],a'))
      .find(e=>[e.title,e.getAttribute('aria-label'),e.innerText].some(t=>t&&new RegExp(${JSON.stringify(
        player ? "liked songs" : ({liked:"liked songs|liked tracks|favorites",library:"library",settings:"settings"})[PAGE])},"i").test(t)));
      if(e)e.click();return !!e})()`);
    if (!clicked) throw Error(`Missing navigation: ${PAGE}`);
    await ready(PAGE==="library" ? `document.body.innerText.includes("On this device")` :
      PAGE==="settings" ? `document.body.innerText.includes("Autoplay similar tracks")` :
      `document.body.innerText.includes("Fixture Track 0002")`);
    await wait(1050);
  }
  if (player) {
    const press = async pattern => {
      const result = await js(`(()=>{const buttons=Array.from(document.querySelectorAll("button"));
        const el=buttons.find(b=>[b.getAttribute("aria-label"),b.title,b.innerText].some(t=>t&&new RegExp(${JSON.stringify(pattern)},"i").test(t)));
        if(!el)return buttons.map(b=>b.getAttribute("aria-label")||b.innerText).slice(-35);
        el.click();return true})()`);
      if(result!==true)throw Error(`Missing ${pattern}: ${result}`);
      await wait(700);
    };
    // Keep source resolution pending; the fixture has no licensed streams.
    await js("window.fetch=()=>new Promise(()=>{});true");
    await press("^play all$");
    if(PAGE!=="mini") await press("open fullscreen player");
    if(PAGE==="queue") await press("queue");
  }
  console.log(await js("document.body.innerText.slice(0,320)"));
  if (!process.env.HOLD || process.env.HOLD === "0") {
    fs.writeFileSync(path.join(out,`electron-${PAGE}-${SIZE}.png`),(await web.capturePage()).toPNG());
  }
  console.log("MEASURE_START", process.uptime());
  if (process.env.SCROLL) {
    await js(`(()=>{
      const el=Array.from(document.querySelectorAll("*")).filter(e=>e.clientHeight>200 &&
        /scroll|auto/.test(getComputedStyle(e).overflowY))
        .sort((a,b)=>b.scrollHeight-a.scrollHeight)[0];
      console.log("scroll "+el.scrollHeight+" "+el.clientHeight);
      if(el.scrollHeight<10000) throw Error("No virtual track list");
      const start=performance.now(), deltas=[];
      let prev=start;
      function frame(t){
        if(t>prev)deltas.push(t-prev);
        prev=t;
        el.scrollTop=(el.scrollHeight-el.clientHeight)*Math.min(1,(t-start)/10000);
        if(t-start<10000)requestAnimationFrame(frame);
        else {
          deltas.sort((a,b)=>a-b);
          console.log("rAF "+deltas.length+" "+[.5,.95,.99].map(q=>deltas[Math.floor(q*deltas.length)])+" scrollTop="+el.scrollTop);
        }
      }
      requestAnimationFrame(frame);
    })()`);
  }
  await wait(Number(process.env.HOLD || 0));
  app.exit(0);
}).catch(error=>{console.error(error);app.exit(1)});
