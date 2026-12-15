export function mountIsland(root: HTMLElement): {
  events: Record<string, (value: unknown) => void>;
  daily(entry:{id:string;heading:string;summary:string}|null,unread:boolean):void;
  alarms(items:{id:string;message:string;destination?:'orders'|'renewals'}[],fresh:boolean,quiet:boolean):void;
  dispose():void;
};
