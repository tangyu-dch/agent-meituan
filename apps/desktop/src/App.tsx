import React from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ArrowRight, LogIn, RefreshCw, Store, Truck } from 'lucide-react';

type Platform = 'kaidianbao' | 'waimai';
type Profile = { profile: string; platform: Platform | null; local_valid: boolean };

export default function App() {
  const [platform, setPlatform] = React.useState<Platform>('kaidianbao');
  const [profiles, setProfiles] = React.useState<Profile[]>([]);
  const [profile, setProfile] = React.useState('');
  const [busy, setBusy] = React.useState(false);
  const [message, setMessage] = React.useState('');
  const refresh = async () => {
    try { setProfiles(await invoke<Profile[]>('login_profiles')); }
    catch (error) { setMessage(String(error)); }
  };
  React.useEffect(() => { void refresh(); }, []);
  const open = async () => {
    setBusy(true); setMessage('');
    try {
      await invoke('login', { platform, profile: profile || null });
      await refresh();
      setMessage('登录成功，账号已保存。现在可以让 AI 采集和分析数据。');
    } catch (error) { setMessage(String(error)); }
    finally { setBusy(false); }
  };
  return <main className="login-shell">
    <header><span className="brand-mark">M</span><span>Agent Meituan</span></header>
    <section className="login-card">
      <span className="eyebrow">商家账号登录</span>
      <h1>打开平台，完成登录</h1>
      <p>账号保存在本机，采集和分析交给 AI 后台处理。</p>
      <div className="platforms" aria-label="选择平台">
        <button className={platform === 'kaidianbao' ? 'platform selected' : 'platform'}
          aria-pressed={platform === 'kaidianbao'} disabled={busy}
          onClick={() => { setPlatform('kaidianbao'); setProfile(''); }}>
          <Store aria-hidden="true" /><strong>美团经营宝</strong><small>团购与门店经营</small>
        </button>
        <button className={platform === 'waimai' ? 'platform selected' : 'platform'}
          aria-pressed={platform === 'waimai'} disabled={busy}
          onClick={() => { setPlatform('waimai'); setProfile(''); }}>
          <Truck aria-hidden="true" /><strong>美团外卖</strong><small>外卖商家经营</small>
        </button>
      </div>
      <label htmlFor="account">登录账号</label>
      <div className="account-row">
        <select id="account" value={profile} disabled={busy} onChange={e => setProfile(e.target.value)}>
          <option value="">添加账号（登录后自动识别名称）</option>
          {profiles.filter(p => p.platform === platform).map(p =>
            <option key={p.profile} value={p.profile}>{p.profile}{p.local_valid ? ' · 已登录' : ' · 需重新登录'}</option>)}
        </select>
        <button className="refresh" onClick={() => void refresh()} disabled={busy} aria-label="刷新账号"><RefreshCw size={18} /></button>
      </div>
      <button className="open-button" disabled={busy} onClick={() => void open()}>
        <LogIn size={19} aria-hidden="true" />{busy ? '等待网页中完成登录…' : '打开登录网页'}<ArrowRight size={18} aria-hidden="true" />
      </button>
      {message && <p className="message" role="status">{message}</p>}
      <footer>扫码、短信和滑块验证请在打开的窗口中手动完成。</footer>
    </section>
  </main>;
}
