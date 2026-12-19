// What the chat's notice says while the kernel connection is down (GroupChat ConnectionNotice). Everything
// live on screen (members, the running line, the roster) is then the state from before the disconnect.
export const CONNECTION_TEXT = {
  connecting: '正在重新连上本机内核…',
  disconnected: '和本机内核断开了：团队暂时收不到你的话，页面上是断开前的状态。',
} as const;
