import './components/pressOrigin.ts'; // before all else: it hears the keys before heldKeys.ts takes any away
import React from 'react';
import ReactDOM from 'react-dom/client';
import { MotionConfig } from 'framer-motion';
import { App } from './App';
import { KernelStatusBanner } from './components/KernelStatusBanner';
import { kernelFetch, setKernelSession } from './api/session';
import { followDisabledButtons } from './components/disabledFocus.ts';
import './components/heldKeys.ts'; // follows the keys from the start, whatever is loaded later
import './index.css';

const root = document.getElementById('root')!;
followDisabledButtons();
function mount() {
  // 系统开启“减少动态效果”时，framer-motion 动画只保留透明度变化
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <MotionConfig reducedMotion="user">
        <App />
        <KernelStatusBanner />
      </MotionConfig>
    </React.StrictMode>,
  );
}

async function start() {
  if (!['127.0.0.1', 'localhost'].includes(location.hostname) || window !== window.top) {
    throw new Error('请从本机打开 AgentFlagship');
  }
  const bridge = window.agentOfficeDesktop;
  if (bridge?.getKernelSession) {
    setKernelSession(await bridge.getKernelSession());
    mount();
    return;
  }
  // Web development only; no unauthenticated credential endpoint or persistent browser state.
  const form = document.createElement('form');
  form.className = 'p-7 space-x-2';
  const input = document.createElement('input');
  input.type = 'password';
  input.autocomplete = 'off';
  input.required = true;
  input.placeholder = '开发终端提示的会话凭据';
  input.setAttribute('aria-label', '本机开发会话凭据');
  const button = document.createElement('button');
  button.textContent = '连接本地服务';
  const status = document.createElement('p');
  status.setAttribute('role', 'alert');
  form.append(input, button, status);
  form.onsubmit = async event => {
    event.preventDefault();
    button.disabled = true;
    const value = input.value.trim();
    input.value = '';
    try {
      setKernelSession(value);
      const response = await kernelFetch('/api/health');
      if (!response.ok || !(await response.json()).ok) throw new Error();
      form.remove();
      mount();
    } catch {
      status.textContent = '无法连接，请检查本地服务与开发凭据。';
      button.disabled = false;
    }
  };
  root.append(form);
}
void start().catch(() => { root.textContent = '本地服务连接失败，请重新启动 AgentFlagship。'; });
