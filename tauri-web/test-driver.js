(async()=>{
  const invoke=window.__TAURI__.core.invoke,bridge=window.__storageBridge;
  const check=(value,message)=>{if(!value)throw new Error(message);};
  const wait=async(fn,ms=30000)=>{const end=performance.now()+ms;while(performance.now()<end){if(fn())return;await new Promise(r=>setTimeout(r,30));}throw new Error('Timed out waiting for game');};
  const result={complete:false,checks:{}};
  try{
    await bridge.ready;const info=await invoke('app_info'),control=info.control||{};result.phase=control.phase;result.game=info.config.gameHtmlPath;result.activeGameId=info.activeGameId;result.dbPath=info.activeDbPath;
    if(control.phase===1){const imported=await invoke('app_test_import_legacy',{path:info.directory+'/legacy.sqlite'});check(imported.imported===1,'Legacy import did not import the synthetic save');await bridge.reloadStorage();result.checks.legacyImported=true;}
    const frame=bridge.frame||await bridge.launchConfiguredGame();
    if(control.phase==='actual'){
      await wait(()=>frame.contentDocument?.getElementById('root')?.childNodes.length>0,90000);
      result.checks.actualGameRendered=true;result.checks.storageProxy=frame.contentWindow.localStorage===bridge.proxy;
      if(control.wml){
        await wait(()=>!!bridge.autosaveStore,90000);result.checks.wmlAutosaveAttached=true;
        const store=bridge.autosaveStore,before=bridge.session.status();
        for(let i=0;i<10;i++)store.setState({...store.getState()});
        check(bridge.session.status().requests>=before.requests+10,'Real game state changes bypassed the save queue');
        await bridge.flushAll();
        check(bridge.session.status().serializations===before.serializations+1,'Real game changes were not coalesced');
        const head=await invoke('proto_head',{mode:'chunks',key:'tavern-game'});
        check(head?.verified&&head.request.manifest.bytes>0,'Real game autosave was not committed');
        check(JSON.parse(bridge.proxy.getItem('tavern-game')).state,'Real game save is not JSON');
        result.checks.realGameStateChangesCommitted=true;
      }
      result.gameErrors=bridge.gameErrors||[];
    }else{
      await wait(()=>frame.contentWindow.__fixtureReady);
      const child=frame.contentWindow;
      check(child.localStorage===bridge.proxy,'The game is not using launcher storage');result.checks.gameUsesNativeStorage=true;
      if(control.phase===1){
        check(child.__before!==null,'The game did not receive the imported legacy value');
        await bridge.flushAll();
        let state=JSON.parse(bridge.proxy.getItem('save-main'));const before=bridge.session.status().serializations;
        for(let i=0;i<10;i++){state={...state,state:{...state.state,turn:i}};bridge.session.requestJSON('save-main',()=>state);}
        const text=bridge.proxy.getItem('save-main');bridge.proxy.setItem('save-slot-0',text);
        bridge.proxy.setItem('edge','\ufeffA\ud800B한글😀');bridge.proxy.setItem('save-slot-1','remove-me');bridge.proxy.removeItem('save-slot-1');
        await bridge.flushAll();check(bridge.session.status().serializations===before+1,'Autosave requests were not coalesced');result.checks.objectAutosaveCoalesced=true;
        await bridge.importBackup(JSON.stringify({__nllBackupVersion:2,localStorage:{settings:'restored',another:'verified'},sessionStorage:{},indexedDB:[]}));
        check(bridge.proxy.getItem('settings')==='restored','Backup import failed');result.checks.backupImportActivated=true;
        await bridge.launchConfiguredGame();await wait(()=>bridge.frame.contentWindow.__fixtureReady);
        check(bridge.proxy.getItem('save-slot-0')===bridge.proxy.getItem('save-main'),'Manual slot differs from autosave');
        await invoke('app_auto_launch',{enabled:true});
        bridge.proxy.setItem('close-marker','pending');bridge.testFailCommit=true;
        await invoke('app_request_close');await wait(()=>!!bridge.lastCloseError);
        check(bridge.session.status().dirty&&!bridge.session.status().closed,'Failed close discarded pending changes');await invoke('app_info');result.checks.failedCloseKeepsWindowAndMemory=true;
      }else{
        check(info.config.autoLaunch&&control.autoLaunch,'Auto launch was not persisted');result.checks.autoLaunchRestored=true;
        check(child.__slot===child.__before,'Manual save was not restored exactly');
        check(bridge.proxy.getItem('close-marker')==='pending','Close did not persist its pending value');
        check(bridge.proxy.getItem('edge')==='\ufeffA\ud800B한글😀','UTF-16 text changed');
        check(bridge.proxy.getItem('save-slot-1')===null,'Deleted slot reappeared');
        check(bridge.proxy.getItem('settings')==='restored','Imported settings did not persist');
        result.checks.restartRestoredSavesAndDeletion=true;result.checks.lazyManualRead=child.__lazyBefore===false;
      }
    }
    bridge.onClosed=async()=>{result.complete=true;result.checks.nativeCloseFlushed=true;await invoke('app_test_report',{report:result});};
    await invoke('app_request_close');
  }catch(error){result.error=String(error.stack||error);try{await invoke('app_test_report',{report:result});}finally{await invoke('app_exit');}}
})();
