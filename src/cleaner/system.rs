pub const SYSTEM_CLEAN_SCRIPT: &str = r#"#!/bin/bash
set -u
DRY="${DRY_RUN:-0}"
FREED=0
REMOVED=0

clean_old_files() {
    local label="$1"
    local dir="$2"
    local maxdepth="$3"
    local age_days="$4"
    shift 4
    [ -d "$dir" ] && [ ! -L "$dir" ] || return 0
    local sec_bytes=0
    local sec_count=0
    while IFS= read -r -d '' f; do
        [ -L "$f" ] && continue
        local sz
        sz=$(stat -f%z "$f" 2>/dev/null || echo 0)
        [[ "$sz" =~ ^[0-9]+$ ]] || sz=0
        if [ "$DRY" = "1" ]; then
            sec_bytes=$((sec_bytes + sz))
            sec_count=$((sec_count + 1))
        elif rm -f "$f" 2>/dev/null; then
            sec_bytes=$((sec_bytes + sz))
            sec_count=$((sec_count + 1))
        fi
    done < <(find "$dir" -maxdepth "$maxdepth" -type f -mtime +"$age_days" "$@" -print0 2>/dev/null || true)
    if [ "$sec_count" -gt 0 ]; then
        FREED=$((FREED + sec_bytes))
        REMOVED=$((REMOVED + sec_count))
        echo "ITEM:${label} (${sec_count} files)|${sec_bytes}"
    fi
}

# System caches, crash logs & telemetry (preserves software updates & active power telemetry)
clean_old_files "System cache files" "/Library/Caches" 5 7 \( -name "*.cache" -o -name "*.tmp" -o -name "*.log" \)
clean_old_files "System crash reports" "/Library/Logs/DiagnosticReports" 1 7
clean_old_files "System logs" "/private/var/log" 3 7 -name "*.log"
clean_old_files "Adobe system logs" "/Library/Logs/Adobe" 4 7
clean_old_files "Creative Cloud logs" "/Library/Logs/CreativeCloud" 4 7
clean_old_files "Diagnostic logs" "/private/var/db/diagnostics" 3 7
clean_old_files "Diagnostic pipeline logs" "/private/var/db/DiagnosticPipeline" 3 7
clean_old_files "Power logs" "/private/var/db/powerlog" 3 7 ! -name "*.PLSQL*"
clean_old_files "Memory violation reports" "/private/var/db/reportmemoryexception/MemoryLimitViolations" 2 30

if [ -f "/Library/Logs/adobegc.log" ] && [ ! -L "/Library/Logs/adobegc.log" ]; then
    if find "/Library/Logs/adobegc.log" -mtime +7 -print -quit 2>/dev/null | grep -q .; then
        sz=$(stat -f%z "/Library/Logs/adobegc.log" 2>/dev/null || echo 0)
        [[ "$sz" =~ ^[0-9]+$ ]] || sz=0
        if [ "$DRY" = "1" ] || rm -f "/Library/Logs/adobegc.log" 2>/dev/null; then
            FREED=$((FREED + sz))
            REMOVED=$((REMOVED + 1))
            echo "ITEM:Adobe GC log|${sz}"
        fi
    fi
fi

if [ -e "/Library/Caches/com.apple.iconservices.store" ] && [ ! -L "/Library/Caches/com.apple.iconservices.store" ]; then
    kb=$(du -sk "/Library/Caches/com.apple.iconservices.store" 2>/dev/null | awk '{print $1}')
    sz=$(( ${kb:-0} * 1024 ))
    if [ "$DRY" = "1" ] || rm -rf "/Library/Caches/com.apple.iconservices.store" 2>/dev/null; then
        FREED=$((FREED + sz))
        REMOVED=$((REMOVED + 1))
        echo "ITEM:Icon services cache|${sz}"
    fi
fi

# Stale Metal/GPU shader caches (>1 day untouched)
gpu_bytes=0
gpu_count=0
for gpu_dir in /private/var/folders/*/*/C/*/com.apple.metal /private/var/folders/*/*/C/*/com.apple.metalfe /private/var/folders/*/*/C/*/com.apple.gpuarchiver; do
    [ -d "$gpu_dir" ] && [ ! -L "$gpu_dir" ] || continue
    recent=$(find "$gpu_dir" -type f -mtime -1 -print -quit 2>/dev/null || true)
    [ -z "$recent" ] || continue
    kb=$(du -sk "$gpu_dir" 2>/dev/null | awk '{print $1}')
    sz=$(( ${kb:-0} * 1024 ))
    if [ "$DRY" = "1" ] || rm -rf "$gpu_dir" 2>/dev/null; then
        gpu_bytes=$((gpu_bytes + sz))
        gpu_count=$((gpu_count + 1))
    fi
done
if [ "$gpu_count" -gt 0 ]; then
    FREED=$((FREED + gpu_bytes))
    REMOVED=$((REMOVED + gpu_count))
    echo "ITEM:Stale Metal/GPU shader caches (${gpu_count})|${gpu_bytes}"
fi

# Stale aerial wallpaper download cache (>1 day untouched)
asset_bytes=0
asset_count=0
for asset_dir in /private/var/folders/*/*/T/com.apple.idleassetsd; do
    [ -d "$asset_dir" ] && [ ! -L "$asset_dir" ] || continue
    recent=$(find "$asset_dir" -type f -mtime -1 -print -quit 2>/dev/null || true)
    [ -z "$recent" ] || continue
    kb=$(du -sk "$asset_dir" 2>/dev/null | awk '{print $1}')
    sz=$(( ${kb:-0} * 1024 ))
    if [ "$DRY" = "1" ] || rm -rf "$asset_dir" 2>/dev/null; then
        asset_bytes=$((asset_bytes + sz))
        asset_count=$((asset_count + 1))
    fi
done
if [ "$asset_count" -gt 0 ]; then
    FREED=$((FREED + asset_bytes))
    REMOVED=$((REMOVED + asset_count))
    echo "ITEM:Wallpaper download cache (${asset_count})|${asset_bytes}"
fi

# Old Chromium framework versions left inside closed browsers (keeps Current symlink)
prune_chromium_versions() {
    local app_name="$1"
    local fw_name="$2"
    local proc_pat="$3"
    local vdir="/Applications/${app_name}.app/Contents/Frameworks/${fw_name}.framework/Versions"
    [ -d "$vdir" ] && [ -L "$vdir/Current" ] || return 0
    if pgrep -f "$proc_pat" >/dev/null 2>&1; then return 0; fi
    local cur
    cur=$(basename "$(readlink "$vdir/Current")" 2>/dev/null || true)
    [ -n "$cur" ] || return 0
    local bytes=0
    local cnt=0
    for d in "$vdir"/*; do
        [ -d "$d" ] && [ ! -L "$d" ] || continue
        local bname
        bname=$(basename "$d")
        [ "$bname" = "$cur" ] && continue
        kb=$(du -sk "$d" 2>/dev/null | awk '{print $1}')
        sz=$(( ${kb:-0} * 1024 ))
        if [ "$DRY" = "1" ] || rm -rf "$d" 2>/dev/null; then
            bytes=$((bytes + sz))
            cnt=$((cnt + 1))
        fi
    done
    if [ "$cnt" -gt 0 ]; then
        FREED=$((FREED + bytes))
        REMOVED=$((REMOVED + cnt))
        echo "ITEM:${app_name} old versions (${cnt})|${bytes}"
    fi
}

prune_chromium_versions "Google Chrome" "Google Chrome Framework" "Google Chrome"
prune_chromium_versions "Brave Browser" "Brave Browser Framework" "Brave Browser"
prune_chromium_versions "Microsoft Edge" "Microsoft Edge Framework" "Microsoft Edge"

# Old Apple-signed Install macOS apps (>14d, different major OS, no pending Software Update)
cur_major=$(sw_vers -productVersion 2>/dev/null | cut -d. -f1 || true)
upd_json=$(plutil -extract RecommendedUpdates json -o - /Library/Preferences/com.apple.SoftwareUpdate.plist 2>/dev/null | tr -d '[:space:]' || true)
if [ "$upd_json" = "[]" ] && [[ "$cur_major" =~ ^[0-9]+$ ]]; then
    for installer in /Applications/Install\ macOS*.app; do
        [ -d "$installer" ] && [ ! -L "$installer" ] || continue
        pgrep -f "$installer" >/dev/null 2>&1 && continue
        plist="$installer/Contents/Info.plist"
        dt_ver=$(/usr/libexec/PlistBuddy -c "Print :DTPlatformVersion" "$plist" 2>/dev/null | cut -d. -f1 || true)
        [ -n "$dt_ver" ] && [ "$dt_ver" != "$cur_major" ] || continue
        if find "$installer" -maxdepth 0 -mtime +14 -print -quit 2>/dev/null | grep -q .; then
            if codesign -dv "$installer" 2>&1 | grep -q "Authority=Software Signing"; then
                kb=$(du -sk "$installer" 2>/dev/null | awk '{print $1}')
                sz=$(( ${kb:-0} * 1024 ))
                if [ "$DRY" = "1" ] || rm -rf "$installer" 2>/dev/null; then
                    FREED=$((FREED + sz))
                    REMOVED=$((REMOVED + 1))
                    echo "ITEM:$(basename "$installer")|${sz}"
                fi
            fi
        fi
    done
fi

echo "SUMMARY:${FREED}|${REMOVED}"
"#;
