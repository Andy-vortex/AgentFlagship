import React, { Suspense } from 'react';

// A panel failure must not unmount the composer or the active conversation.
export function deferredPanel(label:string, load:()=>Promise<React.ComponentType>) {
  const create = () => React.lazy(async () => ({default:await load()}));
  let Panel = create();
  return class DeferredPanel extends React.Component {
    state = {failed:false};
    static getDerivedStateFromError() { return {failed:true}; }
    render() {
      if (this.state.failed) return <div role="alert" className="p-3 text-ao-body text-ao-primary bg-ao-surface">
        {label}暂不可用，请确认本地服务连接。
        <button className="ml-2 underline" onClick={()=>{ Panel=create(); this.setState({failed:false}); }}>重试</button>
      </div>;
      return <Suspense fallback={<div className="p-3 text-ao-body text-ao-secondary" role="status">正在加载{label}…</div>}>
        <Panel />
      </Suspense>;
    }
  };
}
