import React from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Activity, Bot, Database, Download, FileJson, LayoutDashboard, LogIn, RefreshCw, Settings2, Store, UploadCloud } from 'lucide-react';

type Json = Record<string, unknown>;
type Profile = { profile: string; platform?: string; active: boolean; local_valid: boolean; reason?: string; cookie_count: number; expires_in_secs?: number };
type DownloadFile = { name: string; bytes: number };
type Connection = { cli_path: string; download_dir: string; mcp_command: string };
type Tab = 'overview' | 'accounts' | 'sync' | 'data' | 'manifest' | 'settings' | 'ai';

const labels: Record<Tab, string> = { overview: '总览', accounts: '账号与登录', sync: '数据同步', data: '数据库', manifest: '配置生成器', settings: '通知与文件', ai: 'AI 接入' };
const icons: Record<Tab, React.ReactNode> = { overview: <LayoutDashboard />, accounts: <Store />, sync: <RefreshCw />, data: <Database />, manifest: <FileJson />, settings: <Settings2 />, ai: <Bot /> };
const datasets = {
  kaidianbao: ['store', 'store_detail', 'project', 'project_detail', 'order', 'review', 'bill'],
  waimai: ['waimai_store', 'waimai_feedback', 'waimai_order', 'waimai_finance']
};
const placeholders = ['{{today}}', '{{yesterday}}', '{{days_ago:7}}', '{{month_start}}', '{{today_compact}}', '{{now_ms}}', '{{profile}}', '{{cookie:token}}', '{{page}}', '{{page_size}}', '{{offset}}', '{{cursor}}'];
const format = (value: unknown) => JSON.stringify(value, null, 2);
const err = (error: unknown) => String(error);
const api = (path: string, method = 'GET', body?: unknown): Promise<Json> => invoke('api_request', { path, method, body });

function App() {
  const [tab, setTab] = React.useState<Tab>('overview');
  const [platform, setPlatform] = React.useState<'kaidianbao' | 'waimai' | ''>(() => (localStorage.getItem('mt-platform') as 'kaidianbao' | 'waimai') || '');
  const [chooser, setChooser] = React.useState(() => !localStorage.getItem('mt-platform'));
  const [profile, setProfile] = React.useState(() => localStorage.getItem('mt-profile') || '');
  const [profiles, setProfiles] = React.useState<Profile[]>([]);
  const [health, setHealth] = React.useState<Json | null>(null);
  const [connection, setConnection] = React.useState<Connection | null>(null);
  const [busy, setBusy] = React.useState('');
  const [message, setMessage] = React.useState('');
  const [verifyUrl, setVerifyUrl] = React.useState('');
  const [importProfile, setImportProfile] = React.useState('');
  const [importJson, setImportJson] = React.useState('');
  const [dataset, setDataset] = React.useState('');
  const [syncUrl, setSyncUrl] = React.useState('');
  const [mtgsig, setMtgsig] = React.useState('');
  const [placement, setPlacement] = React.useState('header');
  const [signerUrl, setSignerUrl] = React.useState('');
  const [h5guardJs, setH5guardJs] = React.useState('');
  const [vars, setVars] = React.useState('{}');
  const [output, setOutput] = React.useState('');
  const [firstPage, setFirstPage] = React.useState(false);
  const [maxPages, setMaxPages] = React.useState('');
  const [pageSize, setPageSize] = React.useState('');
  const [syncResult, setSyncResult] = React.useState('');
  const [dbSql, setDbSql] = React.useState('SELECT poi_id, store_name, city_name FROM stores LIMIT 20');
  const [dbResult, setDbResult] = React.useState('');
  const [manifest, setManifest] = React.useState(() => localStorage.getItem('mt-manifest') || '{}');
  const [manifestResult, setManifestResult] = React.useState('');
  const [wizard, setWizard] = React.useState({ schema: '', mode: 'api', url: '', listPath: 'data.list', key: 'id', pollUrl: '', pollList: 'data.list', prefix: '' });
  const [sample, setSample] = React.useState('');
  const [downloads, setDownloads] = React.useState<DownloadFile[]>([]);
  const [notifyChannel, setNotifyChannel] = React.useState('auto');
  const [webhook, setWebhook] = React.useState('');
  const [secret, setSecret] = React.useState('');
  const [notifyResult, setNotifyResult] = React.useState('');

  const choose = (next: 'kaidianbao' | 'waimai') => {
    setPlatform(next); localStorage.setItem('mt-platform', next); setChooser(false); setDataset('');
    const match = profiles.find(p => p.platform === next && p.active) || profiles.find(p => p.platform === next);
    setProfile(match?.profile || '');
  };
  React.useEffect(() => { localStorage.setItem('mt-profile', profile); }, [profile]);
  React.useEffect(() => { localStorage.setItem('mt-manifest', manifest); }, [manifest]);
  const refresh = async () => {
    try {
      const [h, p, d, c] = await Promise.all([
        api('/api/v1/health'), api('/api/v1/profiles'), api('/api/v1/downloads'), invoke<Connection>('connection_info')
      ]);
      setHealth(h); setProfiles((p.profiles || []) as Profile[]); setDownloads((d.files || []) as DownloadFile[]); setConnection(c);
      setMessage('已连接本地服务');
    } catch (error) { setMessage(`连接失败：${err(error)}`); }
  };
  React.useEffect(() => { void refresh(); }, []);
  const run = async (name: string, action: () => Promise<void>) => {
    setBusy(name); setMessage('');
    try { await action(); } catch (error) { setMessage(err(error)); }
    finally { setBusy(''); }
  };
  const doLogin = () => void run('login', async () => {
    if (!platform) throw new Error('请先选择平台');
    setMessage('登录窗口已打开，请人工完成验证和选店');
    await invoke('login', { platform, profile: profile.trim() || null });
    await refresh(); setMessage('登录成功，会话已保存');
  });
  const check = (name: string) => void run('check', async () => {
    const result = await api(`/api/v1/profiles/${encodeURIComponent(name)}/check`, 'POST', { verify_url: verifyUrl || null, offline: !verifyUrl, warn_before_hours: 24 });
    setMessage(`${name}：${result.valid ? '有效' : '无效'}，剩余 ${result.expires_in_secs ?? '未知'} 秒`);
    await refresh();
  });
  const doSync = (downloadOnly: boolean) => void run('sync', async () => {
    const parsedVars = JSON.parse(vars);
    const parsedManifest = dataset ? null : JSON.parse(manifest);
    setSyncResult('正在执行，请稍候…');
    try {
      const result = await api('/api/v1/sync', 'POST', {
        profile: profile || null, channel: platform || null, dataset: dataset || null, url: syncUrl || null,
        mtgsig: mtgsig || null, mtgsig_placement: placement, signer_url: signerUrl || null,
        h5guard_js: h5guardJs || null, vars: parsedVars, manifest: parsedManifest, output: output || null,
        first_page: firstPage, max_pages: maxPages ? Number(maxPages) : null, page_size: pageSize ? Number(pageSize) : null,
        download_only: downloadOnly
      });
      setSyncResult(format(result));
      const d = await api('/api/v1/downloads'); setDownloads((d.files || []) as DownloadFile[]);
    } catch (error) { setSyncResult(`错误：${err(error)}`); throw error; }
  });
  const addTarget = () => {
    try {
      if (!wizard.schema.trim() || !wizard.url.trim()) throw new Error('Schema 和目标 URL 必填');
      const obj = JSON.parse(manifest) as Json;
      const schemas = (obj.schemas || {}) as Record<string, unknown>;
      const targets = (obj.targets || []) as Json[];
      schemas[wizard.schema] ||= { table: wizard.schema, key_fields: [wizard.key || 'id'], columns: [{ name: wizard.key || 'id', type: 'string', source: wizard.key || 'id', nullable: false }] };
      const target: Json = { schema: wizard.schema, fetch_mode: wizard.mode, list_path: wizard.listPath || undefined };
      if (wizard.mode === 'export') target.export = { trigger_url: wizard.url, trigger_method: 'POST', poll_url: wizard.pollUrl, poll_list_path: wizard.pollList, match_filename_prefix: wizard.prefix || undefined, match_after_trigger: true, status_path: 'status', ready_values: ['2', 'DONE'], download_url_path: 'url' };
      else target.url = wizard.url;
      targets.push(target); obj.schemas = schemas; obj.targets = targets; obj.vars ||= {};
      setManifest(format(obj)); setMessage('Target 已加入 Manifest');
    } catch (error) { setMessage(`添加失败：${err(error)}`); }
  };
  const exportManifest = () => {
    const blob = new Blob([manifest], { type: 'application/json' });
    const link = document.createElement('a'); link.href = URL.createObjectURL(blob); link.download = 'manifest.json'; link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  };
  const mcpConfig = connection ? format({ mcpServers: { 'agent-meituan': { command: connection.cli_path, args: ['mcp', '--h5guard-js'] } } }) : '';

  return <div className="shell">
    <aside className="sidebar">
      <div className="brand"><div className="brand-mark">M</div><div><strong>Agent Meituan</strong><small>商家数据工作台</small></div></div>
      <div className="nav-heading">工作区</div>
      <nav aria-label="主导航">{(Object.keys(labels) as Tab[]).map(key => <button key={key} className={tab === key ? 'nav active' : 'nav'} onClick={() => setTab(key)}>{icons[key]}<span>{labels[key]}</span></button>)}</nav>
      <div className="sidebar-bottom"><span className={health ? 'live-dot' : 'live-dot offline'} />{health ? '本地服务已连接' : '正在连接本地服务'}<button className="icon-button" aria-label="刷新服务" onClick={() => void refresh()}><RefreshCw size={16} /></button></div>
    </aside>
    <main className="main">
      <header className="topbar"><div><div className="eyebrow">AGENT MEITUAN / {labels[tab]}</div><h1>{labels[tab]}</h1></div><div className="top-actions"><button className="ghost" onClick={() => setChooser(true)}><Store size={17} /> {platform === 'waimai' ? '美团外卖' : platform === 'kaidianbao' ? '美团经营宝' : '选择平台'}</button><button className="primary" onClick={doLogin} disabled={!platform || !!busy}><LogIn size={17} /> {busy === 'login' ? '登录中…' : '登录 / 重新登录'}</button></div></header>
      {message && <div className="notice" role="status">{message}<button onClick={() => setMessage('')} aria-label="关闭提示">×</button></div>}
      <div className="content">
        {tab === 'overview' && <>
          <div className="hero"><div><span className="eyebrow">桌面端 · CLI · AI AGENT</span><h2>一个工作台，管理两个美团平台</h2><p>选择平台和账号，人工完成登录，然后同步、下载和分析门店数据。</p><div className="button-row"><button className="primary" onClick={() => setTab('sync')}><RefreshCw size={17} /> 开始同步</button><button className="light" onClick={() => setTab('accounts')}>管理账号</button></div></div><div className="hero-art"><Activity size={74} strokeWidth={1.2} /></div></div>
          <div className="stats"><article><small>当前平台</small><strong>{platform === 'waimai' ? '美团外卖' : platform ? '美团经营宝' : '未选择'}</strong></article><article><small>当前账号</small><strong>{profile || '未选择'}</strong></article><article><small>保存的账号</small><strong>{profiles.length}</strong></article><article><small>下载文件</small><strong>{downloads.length}</strong></article></div>
          <div className="columns"><section className="card"><h3>账号状态</h3>{profiles.length ? profiles.slice(0, 5).map(p => <div className="list-row" key={p.profile}><span><b>{p.profile}</b><small>{p.platform === 'waimai' ? '美团外卖' : '经营宝'}</small></span><span className={p.local_valid ? 'pill good' : 'pill bad'}>{p.local_valid ? '有效' : '需登录'}</span></div>) : <p className="muted">暂无账号，请先人工登录。</p>}</section><section className="card"><h3>本地服务</h3><div className="key-value"><span>数据库</span><b>{String(health?.backend || '—')}</b></div><div className="key-value"><span>模式</span><b>{String(health?.db_mode || '—')}</b></div><div className="key-value"><span>自动加签</span><b>{health?.signer_configured ? '已启用' : '未启用'}</b></div><button className="text-button" onClick={() => void refresh()}>刷新状态 <RefreshCw size={15} /></button></section></div>
        </>}
        {tab === 'accounts' && <div className="columns"><section className="card wide"><div className="section-head"><div><h2>已保存账号</h2><p>登录后自动保存会话；可在这里检查有效期。</p></div><button className="light" onClick={() => void refresh()}><RefreshCw size={16} /> 刷新</button></div><div className="field"><label htmlFor="verify-url">在线校验 URL（可选）</label><input id="verify-url" value={verifyUrl} onChange={e => setVerifyUrl(e.target.value)} placeholder="留空仅检查本地 Cookie" /></div><div className="table-wrap"><table><thead><tr><th>账号</th><th>平台</th><th>状态</th><th>Cookie</th><th>剩余秒数</th><th></th></tr></thead><tbody>{profiles.map(p => <tr key={p.profile}><td><button className="link" onClick={() => setProfile(p.profile)}>{p.profile}</button>{p.active && <span className="pill subtle">默认</span>}</td><td>{p.platform === 'waimai' ? '外卖' : '经营宝'}</td><td><span className={p.local_valid ? 'pill good' : 'pill bad'}>{p.local_valid ? '有效' : p.reason || '无效'}</span></td><td>{p.cookie_count}</td><td>{p.expires_in_secs ?? '—'}</td><td><button className="small-button" onClick={() => check(p.profile)} disabled={!!busy}>校验</button></td></tr>)}</tbody></table></div>{!profiles.length && <p className="muted">暂无账号。</p>}</section><section className="card"><h2>导入会话</h2><p>从其他设备导出的 session.json 可在这里导入。</p><div className="field"><label htmlFor="import-name">账号名称</label><input id="import-name" value={importProfile} onChange={e => setImportProfile(e.target.value)} placeholder="例如：门店 A" /></div><div className="field"><label htmlFor="import-json">Session JSON</label><textarea id="import-json" rows={8} value={importJson} onChange={e => setImportJson(e.target.value)} placeholder="粘贴 session.json 内容" /></div><button className="primary" disabled={!!busy} onClick={() => void run('import', async () => { await api(`/api/v1/profiles/${encodeURIComponent(importProfile.trim() || 'default')}/import`, 'POST', JSON.parse(importJson)); setImportJson(''); await refresh(); setMessage('会话导入成功'); })}><UploadCloud size={17} /> 导入</button></section></div>}
        {tab === 'sync' && <div className="card form-card"><div className="section-head"><div><h2>同步数据</h2><p>支持内置数据集和 Manifest 自定义目标；mtgsig 可选，默认可自动加签。</p></div><span className="pill subtle">{platform === 'waimai' ? '外卖' : '经营宝'}</span></div><div className="form-grid"><Field label="账号 Profile"><input value={profile} onChange={e => setProfile(e.target.value)} placeholder="选择或输入账号" list="profile-options" /><datalist id="profile-options">{profiles.map(p => <option value={p.profile} key={p.profile} />)}</datalist></Field><Field label="数据集"><select value={dataset} onChange={e => setDataset(e.target.value)}><option value="">Manifest 中的所有目标</option>{(platform ? datasets[platform] : []).map(d => <option key={d} value={d}>{d}</option>)}</select></Field><Field label="输出"><select value={output} onChange={e => setOutput(e.target.value)}><option value="">自动</option><option value="csv">CSV 文件</option><option value="db">数据库</option></select></Field><Field label="URL 覆盖"><input value={syncUrl} onChange={e => setSyncUrl(e.target.value)} placeholder="可选" /></Field><Field label="mtgsig（可选）"><input value={mtgsig} onChange={e => setMtgsig(e.target.value)} placeholder="留空自动加签" /></Field><Field label="签名位置"><select value={placement} onChange={e => setPlacement(e.target.value)}><option value="header">Header</option><option value="query">Query</option></select></Field><Field label="H5guard JS"><input value={h5guardJs} onChange={e => setH5guardJs(e.target.value)} placeholder="留空默认；auto 自动下载；或填写文件路径" /></Field><Field label="Signer URL"><input value={signerUrl} onChange={e => setSignerUrl(e.target.value)} placeholder="可选 http://127.0.0.1:18088" /></Field><Field label="变量 JSON" wide><textarea rows={3} value={vars} onChange={e => setVars(e.target.value)} /></Field><Field label="最大页数"><input type="number" min="0" value={maxPages} onChange={e => setMaxPages(e.target.value)} placeholder="留空全量" /></Field><Field label="每页条数"><input type="number" min="1" value={pageSize} onChange={e => setPageSize(e.target.value)} placeholder="默认" /></Field></div><label className="checkbox"><input type="checkbox" checked={firstPage} onChange={e => setFirstPage(e.target.checked)} /> 仅同步第一页</label><div className="button-row"><button className="primary" onClick={() => doSync(false)} disabled={!!busy}><RefreshCw size={17} /> {busy === 'sync' ? '同步中…' : '执行同步'}</button><button className="light" onClick={() => doSync(true)} disabled={!!busy}><Download size={17} /> 仅下载</button></div><Result value={syncResult} /></div>}
        {tab === 'data' && <div className="columns"><section className="card"><h2>表统计</h2><p>查看当前账号下各数据表的记录数。</p><button className="primary" disabled={!!busy} onClick={() => void run('db', async () => setDbResult(format(await api('/api/v1/db/status', 'POST', { profile: profile || null }))))}><Database size={17} /> 查看表统计</button><Result value={dbResult} /></section><section className="card"><h2>只读 SQL 查询</h2><p>仅支持 SELECT 等只读语句，默认限制 50 行。</p><Field label="SQL"><textarea rows={6} value={dbSql} onChange={e => setDbSql(e.target.value)} /></Field><button className="primary" disabled={!!busy} onClick={() => void run('query', async () => setDbResult(format(await api('/api/v1/db/query', 'POST', { profile: profile || null, sql: dbSql, limit: 50 }))))}>执行查询</button></section></div>}
        {tab === 'manifest' && <><div className="card"><div className="section-head"><div><h2>Manifest 配置生成器</h2><p>编辑 vars、schemas、targets，并直接用于同步。</p></div><div className="button-row"><button className="light" onClick={() => void run('template', async () => setManifest(format(await api('/api/v1/manifest/builtin'))))}>加载内置模板</button><button className="light" onClick={() => { try { setManifest(format(JSON.parse(manifest))); } catch (error) { setMessage(err(error)); } }}>格式化</button><button className="light" onClick={exportManifest}>导出 JSON</button></div></div><div className="studio-grid"><div><h3>添加目标</h3><Field label="Schema 名"><input value={wizard.schema} onChange={e => setWizard({ ...wizard, schema: e.target.value })} /></Field><Field label="取数模式"><select value={wizard.mode} onChange={e => setWizard({ ...wizard, mode: e.target.value })}><option value="api">API</option><option value="download">直接下载</option><option value="export">触发、轮询、下载</option></select></Field><Field label="目标 / 触发 URL"><input value={wizard.url} onChange={e => setWizard({ ...wizard, url: e.target.value })} /></Field><Field label="列表路径"><input value={wizard.listPath} onChange={e => setWizard({ ...wizard, listPath: e.target.value })} /></Field><Field label="主键字段"><input value={wizard.key} onChange={e => setWizard({ ...wizard, key: e.target.value })} /></Field>{wizard.mode === 'export' && <><Field label="轮询 URL"><input value={wizard.pollUrl} onChange={e => setWizard({ ...wizard, pollUrl: e.target.value })} /></Field><Field label="轮询列表路径"><input value={wizard.pollList} onChange={e => setWizard({ ...wizard, pollList: e.target.value })} /></Field><Field label="文件名前缀"><input value={wizard.prefix} onChange={e => setWizard({ ...wizard, prefix: e.target.value })} /></Field></>}<div className="button-row"><button className="primary" onClick={addTarget}>加入 Manifest</button></div><h3>占位符</h3><div className="chips">{placeholders.map(p => <button key={p} className="chip" onClick={() => { void navigator.clipboard.writeText(p); setMessage(`已复制 ${p}`); }}>{p}</button>)}</div></div><div><label className="editor-label" htmlFor="manifest-editor">Manifest JSON</label><textarea id="manifest-editor" className="code-editor" spellCheck={false} value={manifest} onChange={e => setManifest(e.target.value)} /><div className="button-row"><button className="light" onClick={() => void run('ddl', async () => { const result = await api('/api/v1/db/schema', 'POST', { manifest: JSON.parse(manifest) }); setManifestResult(((result.statements || []) as string[]).join(';\n\n')); })}>预览 DDL</button><button className="primary" onClick={() => { setDataset(''); setTab('sync'); }}>用于同步</button></div></div></div></div><div className="card"><h3>样本解析</h3><p>对当前 Schema 的样本响应进行解析，检查 list_path 和字段规则。</p><Field label="样本 JSON"><textarea rows={5} value={sample} onChange={e => setSample(e.target.value)} placeholder='{"data":{"list":[]}}' /></Field><button className="light" onClick={() => void run('preview', async () => { const obj = JSON.parse(manifest); const schema = obj.schemas?.[wizard.schema]; if (!schema) throw new Error('当前 Manifest 中找不到此 Schema'); setManifestResult(format(await api('/api/v1/manifest/preview-parse', 'POST', { schema_name: wizard.schema, schema, raw_payload: sample, list_path: wizard.listPath || null, vars: obj.vars || {} }))); })}>试解析</button><Result value={manifestResult} /></div></>}
        {tab === 'settings' && <div className="columns"><section className="card"><h2>下载文件</h2><p>同步和导出的文件保存在本机。</p><div className="button-row"><button className="light" onClick={() => void run('downloads', async () => { const d = await api('/api/v1/downloads'); setDownloads((d.files || []) as DownloadFile[]); })}><RefreshCw size={16} /> 刷新</button><button className="primary" onClick={() => void invoke('open_download_dir')}><Download size={16} /> 打开文件夹</button></div><p className="path">{connection?.download_dir}</p>{downloads.map(file => <div className="list-row" key={file.name}><b>{file.name}</b><small>{file.bytes.toLocaleString()} bytes</small></div>)}</section><section className="card"><h2>通知通道测试</h2><p>验证企微、钉钉、飞书或通用 Webhook 地址。</p><Field label="通道"><select value={notifyChannel} onChange={e => setNotifyChannel(e.target.value)}>{['auto', 'wecom', 'dingtalk', 'feishu', 'webhook'].map(c => <option value={c} key={c}>{c}</option>)}</select></Field><Field label="Webhook URL"><input value={webhook} onChange={e => setWebhook(e.target.value)} /></Field><Field label="Secret（可选）"><input type="password" value={secret} onChange={e => setSecret(e.target.value)} /></Field><button className="primary" disabled={!!busy} onClick={() => void run('notify', async () => setNotifyResult(format(await api('/api/v1/notify/test', 'POST', { channel: notifyChannel, webhook_url: webhook, secret: secret || null }))))}>发送测试通知</button><Result value={notifyResult} /></section></div>}
        {tab === 'ai' && <div className="columns">
          <section className="card"><h2>豆包 Skill · 直接调用 CLI</h2><p>适合可执行本机命令的豆包环境。Skill 会按顺序检查账号、发现数据集、同步和查询，无需 MCP。</p><button className="primary" disabled={!!busy} onClick={() => void run('skill', async () => { const path = await invoke<string>('export_skill'); const d = await api('/api/v1/downloads'); setDownloads((d.files || []) as DownloadFile[]); setMessage(`Skill 已导出：${path}`); })}>导出 Skill ZIP</button><p className="muted">导入后将 CLI 路径配置为：{connection?.cli_path}</p></section>
          <section className="card"><h2>本地 MCP 客户端</h2><p>支持启动 stdio MCP 服务的 AI 工具。将下面的配置加入客户端：</p><pre className="code-block">{mcpConfig || '正在读取 CLI 路径…'}</pre><button className="light" onClick={() => { void navigator.clipboard.writeText(mcpConfig); setMessage('MCP 配置已复制'); }} disabled={!mcpConfig}>复制配置</button></section>
          <section className="card wide"><h2>远程 MCP 连接器</h2><p>豆包等远程连接器需要公网 HTTPS。把 <code>agent-meituan serve</code> 部署在服务端，经 HTTPS 反向代理提供 <code>/mcp</code>，并配置 Bearer Token。</p><pre className="code-block">agent-meituan serve --listen 127.0.0.1:8787 --token &lt;SECRET&gt; --h5guard-js</pre><p>连接地址：<code>https://你的域名/mcp</code></p></section>
        </div>}
      </div>
    </main>
    {chooser && <div className="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="choose-title"><div className="modal"><span className="eyebrow">选择工作平台</span><h2 id="choose-title">今天要管理哪个平台？</h2><p>选择后可使用已有账号，也可从右上角重新登录。</p><div className="platform-grid"><button className="platform-card" onClick={() => choose('kaidianbao')}><Store size={30} /><strong>美团经营宝</strong><span>门店、项目、订单和经营数据</span><span className="card-arrow">进入工作台 →</span></button><button className="platform-card" onClick={() => choose('waimai')}><Download size={30} /><strong>美团外卖</strong><span>外卖门店、订单、评价和财务</span><span className="card-arrow">进入工作台 →</span></button></div>{platform && <button className="modal-cancel" onClick={() => setChooser(false)}>取消</button>}</div></div>}
  </div>;
}

function Field({ label, children, wide = false }: { label: string; children: React.ReactNode; wide?: boolean }) { return <label className={wide ? 'field wide' : 'field'}><span>{label}</span>{children}</label>; }
function Result({ value }: { value: string }) { return value ? <pre className="result" role="status">{value}</pre> : null; }

export default App;
