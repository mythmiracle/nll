const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto'),{spawn,execFileSync}=require('node:child_process');
globalThis.crypto ||= crypto.webcrypto;
const {createStorageChunkCodec}=require('../storage-chunks.js');
const root=path.resolve(__dirname,'..'),scratch=path.join(root,'.tmp/tauri-launcher');
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
async function run(binary,dir,game,control){
  fs.writeFileSync(path.join(dir,'test-control.json'),JSON.stringify(control));
  const reportFile=path.join(dir,'integration-report.json');if(fs.existsSync(reportFile))fs.renameSync(reportFile,path.join(dir,'integration-report-'+Date.now()+'.json'));
  const log=fs.openSync(path.join(dir,'host-'+control.phase+'.log'),'a');
  const process=spawn(binary,['--test-data',dir,'--game',game],{windowsHide:true,stdio:['ignore',log,log]});fs.closeSync(log);
  try{for(let i=0;i<1800;i++){
    try{const report=JSON.parse(fs.readFileSync(reportFile,'utf8'));if(report.error)throw new Error(report.error);if(report.complete){for(const [key,value]of Object.entries(report.checks||{}))if(value!==true)throw Error('Failed check: '+key);for(let j=0;j<100&&process.exitCode===null;j++)await sleep(100);if(process.exitCode!==0)throw Error('App did not close successfully');return report;}}catch(error){if(error.message&&!['ENOENT','SyntaxError'].some(s=>error.code===s||error.name===s))throw error;}
    if(process.exitCode!==null)throw Error('Launcher exited '+process.exitCode+'; see '+dir);await sleep(100);
  }throw Error('Launcher integration timed out: '+dir);}finally{if(process.exitCode===null)process.kill();}
}
async function main(){
  fs.mkdirSync(scratch,{recursive:true});const dir=fs.mkdtempSync(path.join(scratch,'run-'));fs.mkdirSync(path.join(dir,'game'));
  const text=JSON.stringify({state:{turn:1,synthetic:'x'.repeat(24*1024*1024),unicode:'한글😀'},version:59});fs.writeFileSync(path.join(dir,'payload.json'),text);
  const codec=createStorageChunkCodec(),manifest=(await codec.encode(text)).manifest;
  const commit={id:crypto.randomUUID(),baseId:'',revision:1,updatedAt:100,legacyUpdatedAt:0,entries:{'save-main':manifest.root}};commit.rootHash=await codec.snapshotRoot(commit);
  fs.writeFileSync(path.join(dir,'legacy-meta.json'),JSON.stringify({manifest,commit:{...commit,hashes:commit.entries,verified:true}}));
  execFileSync('python',[path.join(__dirname,'create-tauri-legacy.py'),dir],{windowsHide:true});
  const legacyHash=crypto.createHash('sha256').update(fs.readFileSync(path.join(dir,'legacy.sqlite'))).digest('hex');
  const game=path.join(dir,'game/index.html');fs.writeFileSync(game,`<!doctype html><meta charset="utf-8"><title>Synthetic game</title><div id="root">Synthetic game</div><script>
window.__lazyBefore=parent.__storageBridge.session.isLoaded('save-slot-0');window.__before=localStorage.getItem('save-main');
if(!localStorage.getItem('fixture-seeded')){const r=new XMLHttpRequest();r.open('GET','/__test_payload__.json',false);r.send();if(r.status!==200)throw Error('fixture payload missing');JSON.parse(r.responseText);localStorage.setItem('save-main',r.responseText);localStorage.setItem('save-slot-0',r.responseText);localStorage.setItem('fixture-seeded','yes');}
window.__slot=localStorage.getItem('save-slot-0');window.__fixtureReady=true;<\/script>`);
  const binary=path.join(root,'dist-tauri/nll-launcher.exe');if(!fs.existsSync(binary))throw Error('Run build-tauri.ps1 first');
  const reports=[];reports.push(await run(binary,dir,game,{phase:1}));const phase2=await run(binary,dir,game,{phase:2,autoLaunch:true});reports.push(phase2);
  const expected=JSON.parse(text);expected.state.turn=9;
  const expectedHash=crypto.createHash('sha256').update(JSON.stringify(expected)).digest('hex');
  const dbPath=phase2.dbPath||path.join(dir,'storage.sqlite');
  const diskVerification=JSON.parse(execFileSync('python',[path.join(root,'tests/verify-sqlite.py'),dbPath,expectedHash,'--rust'],{encoding:'utf8',windowsHide:true}));
  if(crypto.createHash('sha256').update(fs.readFileSync(path.join(dir,'legacy.sqlite'))).digest('hex')!==legacyHash)throw Error('Legacy source changed');
  const actual=process.argv.indexOf('--game');if(actual>=0){const actualDir=fs.mkdtempSync(path.join(scratch,'actual-'));reports.push(await run(binary,actualDir,path.resolve(process.argv[actual+1]),{phase:'actual',wml:true}));}
  const result={complete:true,isolatedDirectory:dir,legacyUnchanged:true,diskVerification,reports};fs.writeFileSync(path.join(scratch,'report.json'),JSON.stringify(result,null,2));console.log(JSON.stringify(result,null,2));
}
main().catch(e=>{console.error(e.stack);process.exitCode=1;});
