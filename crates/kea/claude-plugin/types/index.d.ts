/** This process of Claude Code had a remote control, or a `/remote-control`, that nobody ended for sure. */
export type KeaConnects = boolean

declare module 'claude-code' {
  interface PluginState {
    /** What `hooks/register.tsx` must know after a reload of its code. */
    kea: { connects: KeaConnects }
  }
}
