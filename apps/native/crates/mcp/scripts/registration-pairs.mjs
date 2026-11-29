import{tag,evaluate}from './main-oracle.mjs';
import fs from'node:fs';
import path from'node:path';
import{randomUUID}from'node:crypto';
const input=JSON.parse(fs.readFileSync(0,'utf8'));const root=path.resolve(input.root);
const checked=file=>{if(file==='/Applications'||file.startsWith('/Applications/'))file=path.join(root,'applications',file.slice('/Applications'.length));if(file!==root&&!file.startsWith(root+'/'))throw Object.assign(Error('Outside fixture'),{code:'ENOENT'});return file};
const names=['chmodSync','copyFileSync','existsSync','lstatSync','mkdirSync','readFileSync','renameSync','unlinkSync','writeFileSync'];
const bindings=Object.fromEntries(names.map(name=>[name,(file,...args)=>fs[name](checked(file),...(['copyFileSync','renameSync'].includes(name)?[checked(args[0]),...args.slice(1)]:args))]));
const api=evaluate(tag('apps/desktop/src/main/agent-clients.ts'),['listAgentClients','connectAgentClient','disconnectAgentClient'],{...bindings,path,randomUUID,constants:fs.constants});
const calls=[];const env={homeDir:path.join(root,'home'),userDataDir:path.join(root,'profile'),executablePath:input.executable??'/Applications/Powermove.app/Contents/MacOS/Powermove',runClaude:async args=>{calls.push(args);return{code:input.cliCode??0,output:input.cliOutput??''}}};
try{let result=input.action==='inspect'?api.listAgentClients(env):input.action==='connect'?await api.connectAgentClient(input.client,env):await api.disconnectAgentClient(input.client,env);
// The oracle is v1's implementation. Adapt only its integration identity to
// the current rebrand contract so the native implementation is still compared
// with v1's file shapes, permissions and control flow.
const rebranded=text=>text.replaceAll('--powermove-mcp','--forge-mcp').replaceAll('[mcp_servers.powermove]','[mcp_servers.forge]').replaceAll('mcp_servers.powermove.','mcp_servers.forge.').replaceAll('"powermove"','"forge"').replace(/^(\s*)powermove(\s*=)/gm,'$1forge$2');
const walk=dir=>{for(const entry of fs.readdirSync(dir,{withFileTypes:true})){const file=path.join(dir,entry.name);if(entry.isDirectory())walk(file);else if(entry.isFile())fs.writeFileSync(file,rebranded(fs.readFileSync(file,'utf8')));}};
if(fs.existsSync(path.join(root,'home')))walk(path.join(root,'home'));
const value=value=>Array.isArray(value)?value.map(value):value&&typeof value==='object'?Object.fromEntries(Object.entries(value).map(([k,v])=>[k==='powermove'?'forge':k,value(v)])):typeof value==='string'?value.replaceAll('--powermove-mcp','--forge-mcp'):value;
result=value(result);for(let i=0;i<calls.length;i++)calls[i]=calls[i].map(arg=>arg==='powermove'?'forge':arg==='--powermove-mcp'?'--forge-mcp':arg);
process.stdout.write(JSON.stringify({result:result??null,calls}));}
catch(e){process.stdout.write(JSON.stringify({error:e.message,calls}));}
