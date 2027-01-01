import urllib.request, json, tarfile, hashlib, base64, pathlib
root=pathlib.Path(__file__).resolve().parents[5]
(root/'work').mkdir(exist_ok=True)
manifest=json.loads((root/'apps/native/crates/agents/fixtures/runtime-pins.json').read_text())
layouts=[]
for system,provider,arch in [(s,p,a) for s in ['darwin','linux'] for p in ['codex','claude'] for a in ['arm64','x64']]:
 version=f"{manifest['codex']}-{system}-{arch}" if provider=='codex' else manifest['claude']
 package='@openai/codex' if provider=='codex' else f'@anthropic-ai/claude-code-{system}-{arch}'
 metadata=json.load(urllib.request.urlopen('https://registry.npmjs.org/'+package.replace('/','%2F')+'/'+version))
 pin_name=f'@openai/codex-{system}-{arch}' if provider=='codex' else package
 pin=next(p for p in manifest['pins'] if p['package']==pin_name)
 expected=pin['integrity']
 assert metadata['dist']['integrity']==expected
 archive=root/'work'/f'{provider}-{system}-{arch}.tgz'
 digest=hashlib.sha512()
 with urllib.request.urlopen(metadata['dist']['tarball']) as source, archive.open('wb') as out:
  while chunk:=source.read(65536):
   digest.update(chunk);out.write(chunk)
 assert 'sha512-'+base64.b64encode(digest.digest()).decode()==expected
 # A Linux pin names its size too: the app shows the download against it.
 assert 'size' in pin or system!='linux'
 assert pin.get('size',archive.stat().st_size)==archive.stat().st_size
 with tarfile.open(archive,'r:gz') as tar:
  entries=[{'name':e.name,'kind':e.type.decode(),'mode':oct(e.mode),'size':e.size} for e in tar]
 layouts.append({'package':package+'@'+version,'integrity':expected,'entries':entries})
 print(provider,system,arch,len(entries),'entries, verified SRI',flush=True)
(root/'apps/native/crates/agents/fixtures/runtime-layout.json').write_text(json.dumps({'source':'public pinned npm tarball headers; no executable launched','layouts':layouts},indent=2)+'\n')
