# Real compositor-level input + screen capture on GNOME Wayland via Mutter's
# RemoteDesktop/ScreenCast D-Bus APIs. Reads commands from a FIFO:
#   shot <png> | move <x> <y> | click | scroll <steps> | type <text> | key <keysym-hex> | quit
import os, sys, subprocess, time
import gi
gi.require_version('Gio', '2.0'); gi.require_version('GLib', '2.0')
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(dest, path, iface, method, args=None, rtype=None):
    return bus.call_sync(dest, path, iface, method, args, rtype, Gio.DBusCallFlags.NONE, -1, None)
RD='org.gnome.Mutter.RemoteDesktop'; SC='org.gnome.Mutter.ScreenCast'
rd_path = call(RD,'/org/gnome/Mutter/RemoteDesktop',RD,'CreateSession').unpack()[0]
sid = call(RD, rd_path, 'org.freedesktop.DBus.Properties', 'Get', GLib.Variant('(ss)',(RD+'.Session','SessionId'))).unpack()[0]
sc_path = call(SC,'/org/gnome/Mutter/ScreenCast',SC,'CreateSession',GLib.Variant('(a{sv})',({'remote-desktop-session-id':GLib.Variant('s',sid)},))).unpack()[0]
stream = call(SC, sc_path, SC+'.Session','RecordMonitor',GLib.Variant('(sa{sv})',('',{'cursor-mode':GLib.Variant('u',1)}))).unpack()[0]
node = {}
def on_sig(conn, sender, path, iface, signal, params, *_):
    if signal == 'PipeWireStreamAdded': node['id'] = params.unpack()[0]
bus.signal_subscribe(None, SC+'.Stream', 'PipeWireStreamAdded', stream, None, Gio.DBusSignalFlags.NONE, on_sig)
call(RD, rd_path, RD+'.Session', 'Start')
ctx = GLib.MainContext.default()
t0=time.time()
while 'id' not in node and time.time()-t0 < 5: ctx.iteration(False); time.sleep(0.02)
print('session', rd_path, 'stream', stream, 'node', node.get('id'), flush=True)
S = RD+'.Session'
def ptr(x,y): call(RD, rd_path, S, 'NotifyPointerMotionAbsolute', GLib.Variant('(sdd)',(stream,float(x),float(y))))
def btn(down): call(RD, rd_path, S, 'NotifyPointerButton', GLib.Variant('(ib)',(0x110,down)))
def keysym(k,down): call(RD, rd_path, S, 'NotifyKeyboardKeysym', GLib.Variant('(ub)',(k,down)))
def shot(p):
    subprocess.run(['gst-launch-1.0','-q','pipewiresrc','path=%d'%node['id'],'num-buffers=4','!','videoconvert','!','pngenc','snapshot=true','!','filesink','location='+p],timeout=20)
fifo = os.environ.get("RD_FIFO", "/tmp/gpui-cef-rd.fifo")
if not os.path.exists(fifo): os.mkfifo(fifo)
while True:
    with open(fifo) as f:
        for line in f:
            ctx.iteration(False)
            parts=line.rstrip('\n').split(' ',1); cmd=parts[0]; arg=parts[1] if len(parts)>1 else ''
            try:
                if cmd=='quit': call(RD, rd_path, S, 'Stop'); print('stopped',flush=True); sys.exit(0)
                elif cmd=='shot': shot(arg); print('shot',arg,flush=True)
                elif cmd=='move': x,y=arg.split(); ptr(x,y); print('move',x,y,flush=True)
                elif cmd=='click': btn(True); time.sleep(0.05); btn(False); print('click',flush=True)
                elif cmd=='scroll': call(RD, rd_path, S, 'NotifyPointerAxisDiscrete', GLib.Variant('(ui)',(0,int(arg)))); print('scroll',arg,flush=True)
                elif cmd=='type':
                    for ch in arg: keysym(ord(ch),True); keysym(ord(ch),False); time.sleep(0.04)
                    print('typed',repr(arg),flush=True)
                elif cmd=='key': k=int(arg,16); keysym(k,True); keysym(k,False); print('key',arg,flush=True)
            except Exception as e: print('ERR',cmd,e,flush=True)
