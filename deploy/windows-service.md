# Running the agent as a Windows service

A weighbridge PC is usually Windows, and the operator should not have to start anything by hand when
the machine reboots. Two ways, both fine; nssm is the one to pick because it restarts a dead process
and keeps the log.

## Option A — nssm (recommended)

```powershell
# 1. Build on the target (or copy the binary you cross-compiled):
#    GOOS=windows GOARCH=amd64 go build -o agent.exe .
mkdir C:\weighbridge-agent
copy agent.exe C:\weighbridge-agent\
copy config.json C:\weighbridge-agent\

# 2. Install the service
nssm install WeighbridgeAgent "C:\weighbridge-agent\agent.exe" "-config C:\weighbridge-agent\config.json"
nssm set WeighbridgeAgent AppDirectory C:\weighbridge-agent

# 3. Restart policy: this is the half of the hang proof that lives outside the process.
#    The agent exits with code 2 when the port stays silent through every reopen.
nssm set WeighbridgeAgent AppExit Default Restart
nssm set WeighbridgeAgent AppRestartDelay 3000
nssm set WeighbridgeAgent AppThrottle 10000

# 4. Logs (the agent also writes to stdout, which nssm can capture)
nssm set WeighbridgeAgent AppStdout C:\weighbridge-agent\agent.log
nssm set WeighbridgeAgent AppStderr C:\weighbridge-agent\agent.log
nssm set WeighbridgeAgent AppRotateFiles 1
nssm set WeighbridgeAgent AppRotateBytes 10485760

nssm start WeighbridgeAgent
```

Check it: `curl http://127.0.0.1:8765/health` should answer with `"port_open": true` once the
indicator is streaming.

## Option B — sc.exe (no extra tool)

```powershell
sc.exe create WeighbridgeAgent binPath= "C:\weighbridge-agent\agent.exe -config C:\weighbridge-agent\config.json" start= auto
sc.exe failure WeighbridgeAgent reset= 86400 actions= restart/3000/restart/3000/restart/3000
sc.exe start WeighbridgeAgent
```

`sc.exe` cannot capture stdout, so set `log.file` in `config.json` if you use this path.

## Things that bite on Windows

- **COM port already in use.** Only one process may hold `COM3`. If a vendor's weighing program is
  still running, the agent will log `cannot open port … Access is denied` and retry forever. Close the
  other program, or let the agent own the port and have that other program read from the agent.
- **COM number changes.** A USB-serial adapter can come back as `COM5` after being moved. Either keep
  it in the same physical port, rename it in Device Manager (*Port Settings → Advanced → COM Port
  Number*), or update `source.serial.port` and restart.
- **Console window.** `sc.exe`/nssm run it as a real service, so no window appears. Do not "fix" a
  missing window by putting a shortcut in Startup — that runs a second copy that cannot open the port.
- **Firewall.** The default `listen.host` is `127.0.0.1`, so nothing needs to be opened. Only if you
  set `listen.allow_lan_read` do you need an inbound rule, scoped to the station subnet.
