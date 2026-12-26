![Auto Lunge](banner.png)

# ⚔️ Auto Lunge 0.1.0  
A client-side mod for Starling that does the **lunge swap** for you.

**What it does**  
Press attack/break and it switches to your Lunge spear, jabs, and swaps straight back to your item, skipping most of the spear's cooldown.

**Features**  
🗡️ Tap for one lunge, hold or mash for more  
✋ Works from any item (an empty hand recharges fastest)  
🛡️ Stops before your spear breaks  
⌨️ Hold **R** for non-stop lunging  
⚙️ Settings in Options > Mods

**Commands**  
`/lunge` – start/stop non-stop lunging  
`/lungeattack` – turn attack-button lunging off/on

**Install**  
Import `auto_lunge.smod` into Starling, compile it in Options > Mods, and put a Lunge spear in your hotbar.

**Heads up**  
• While it's on, attack won't hit or break blocks. Use `/lungeattack` to switch back.  
• Many servers ban this as cheating. Use it only where it's allowed.  
• Mojang plans to fix attribute swapping, so an update could break it.  
• Beta: please report bugs!

## Build

    cargo sunrise-mod check
    cargo sunrise-mod build

## Licence

MIT
