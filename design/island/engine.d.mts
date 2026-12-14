export function mountIsland(root: HTMLElement): {
  events: Record<string, (value: unknown) => void>;
  daily(entry:{id:string;heading:string;summary:string}|null,unread:boolean):void;
  dispose():void;
};
