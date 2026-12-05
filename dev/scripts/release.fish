#!/usr/bin/env fish
# release.fish - Automated version release script for Pacsea
#
# What: Automates the entire release workflow including version bumps,
#       documentation, building, and AUR publishing.
#
# Usage:
#   ./release.fish [--dry-run] [--from-phase 5] [--pkgrel MODE] [version]
#
# Options:
#   --dry-run    Preview all changes without executing them
#   --from-phase N   Jump in at phase N (only 5 supported: AUR SHA, pushes, PKGBUILD sync, wiki)
#   --pkgrel     How to adjust AUR PKGBUILD pkgrel after setting pkgver:
#                reset — set pkgrel to 1 (use when pkgver bumps)
#                keep  — leave pkgrel unchanged
#                bump  — increment numeric pkgrel by 1 (same pkgver, packaging change)
#                If omitted and stdin is a TTY, you are prompted; else defaults to reset.
#   version      New version (e.g., 0.6.2). If not provided, will prompt.
#
# Details:
#   This script guides through the complete release process:
#   1. Version update in Cargo.toml
#   2. Documentation (release notes, announcements, README, wiki)
#   3. PKGBUILD updates
#   4. Build; tag push triggers the GitHub Release workflow (no local gh release create)
#   5. AUR publishing

# Use one implementation for unattended release decisions in both shells.
for argument in $argv
    if contains -- $argument --yes -y --non-interactive
        exec bash (dirname (status filename))/release.sh $argv
    end
end

# ============================================================================
# Configuration
# ============================================================================

set -g PACSEA_DIR (realpath (dirname (status filename))/../..)
set -g AUR_BIN_DIR "$HOME/aur-packages/pacsea-bin"
set -g AUR_GIT_DIR "$HOME/aur-packages/pacsea-git"
# Must match matrix `asset` names in .github/workflows/release.yml (uploaded release filenames).
set -g RELEASE_ASSET_X86_64 pacsea-x86_64
set -g RELEASE_ASSET_AARCH64 pacsea-aarch64
set -g WIKI_DIR "$HOME/Dokumente/GitHub/Pacsea.wiki"
set -g DRY_RUN false
set -g PKGREL_MODE ''
set -g PKGREL_FROM_CLI false
# 0 = full release; 5 = phase 5 only (AUR/wiki after CI uploaded assets).
set -g START_FROM_PHASE 0

# Colors for output - use functions to avoid variable interpolation issues
function _red; set_color red; end
function _green; set_color green; end
function _yellow; set_color yellow; end
function _blue; set_color blue; end
function _cyan; set_color cyan; end
function _magenta; set_color magenta; end
function _reset; set_color normal; end
function _bold; set_color --bold; end
function _bold_cyan; set_color --bold cyan; end
function _bold_green; set_color --bold green; end

# ============================================================================
# Helper Functions
# ============================================================================

function log_info
    _blue; echo -n "[INFO] "; _reset; echo $argv
end

function log_success
    _green; echo -n "[SUCCESS] "; _reset; echo $argv
end

function log_warn
    _yellow; echo -n "[WARN] "; _reset; echo $argv
end

function log_error
    _red; echo -n "[ERROR] "; _reset; echo $argv
end

function log_step
    echo
    _magenta; echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"; _reset
    _bold_cyan; echo "  STEP: $argv"; _reset
    _magenta; echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"; _reset
end

function log_phase
    echo
    _bold_green; echo "════════════════════════════════════════════════════════════════════════"; _reset
    _bold_green; echo "  PHASE: $argv"; _reset
    _bold_green; echo "════════════════════════════════════════════════════════════════════════"; _reset
end

function dry_run_cmd
    if test "$DRY_RUN" = true
        _yellow; echo -n "[DRY-RUN] Would execute: "; _reset; echo $argv
        return 0
    else
        eval $argv
        return $status
    end
end

function confirm_continue
    set -l msg $argv[1]
    if test -z "$msg"
        set msg "Continue?"
    end
    
    while true
        _cyan; echo -n "$msg [Y/n]: "; _reset
        read response
        switch (string lower $response)
            case '' y yes
                return 0
            case n no
                return 1
            case '*'
                echo "Please answer y or n"
        end
    end
end

function wait_for_user
    set -l msg $argv[1]
    if test -z "$msg"
        set msg "Press Enter to continue..."
    end
    _cyan; echo -n $msg; _reset
    read
end

function validate_semver
    set -l ver_str $argv[1]
    if string match -rq -- '^[0-9]+\.[0-9]+\.[0-9]+$' $ver_str
        return 0
    else
        return 1
    end
end

function wait_for_release_asset
    set -l tag $argv[1]
    set -l asset_name $argv[2]
    set -l max_attempts 15
    set -l sleep_seconds 8
    set -l asset_url "https://github.com/Firstp1ck/Pacsea/releases/download/$tag/$asset_name"
    
    log_info "Checking release asset availability: $asset_url"
    
    for i in (seq 1 $max_attempts)
        if curl -fsIL "$asset_url" >/dev/null 2>&1
            log_success "Release asset is available (attempt $i/$max_attempts)"
            return 0
        end
        
        if test $i -lt $max_attempts
            log_warn "Asset not ready yet (attempt $i/$max_attempts), retrying in $sleep_seconds seconds..."
            sleep $sleep_seconds
        end
    end
    
    log_error "Release asset is still unavailable after $max_attempts attempts"
    log_error "URL checked: $asset_url"
    return 1
end

function extract_first_sha256
    set -l pkgbuild_file $argv[1]
    
    if not test -f "$pkgbuild_file"
        return 1
    end
    
    set -l first_sha (string match -r -g '[0-9a-f]{64}' (cat "$pkgbuild_file") | head -n 1)
    if test -n "$first_sha"
        echo "$first_sha"
        return 0
    end
    
    return 1
end

function get_current_version
    grep -m1 '^version = ' "$PACSEA_DIR/Cargo.toml" | sed 's/version = "\(.*\)"/\1/'
end

function is_prerelease_version
    # Returns 0 (true) if version is < 1.0.0 (prerelease)
    # Returns 1 (false) if version is >= 1.0.0 (stable)
    set -l ver_str $argv[1]
    set -l major (string split '.' $ver_str)[1]
    if test "$major" -lt 1 2>/dev/null
        return 0
    else
        return 1
    end
end

function is_major_or_minor_change
    # Returns 0 (true) if major or minor version changed (not just patch)
    # Returns 1 (false) if only patch version changed
    set -l old_ver $argv[1]
    set -l new_ver $argv[2]
    
    set -l old_parts (string split '.' $old_ver)
    set -l new_parts (string split '.' $new_ver)
    
    set -l old_major $old_parts[1]
    set -l old_minor $old_parts[2]
    set -l new_major $new_parts[1]
    set -l new_minor $new_parts[2]
    
    # Check if major or minor changed
    if test "$old_major" != "$new_major"
        return 0
    else if test "$old_minor" != "$new_minor"
        return 0
    else
        return 1
    end
end

# ============================================================================
# Phase 1: Version Update
# ============================================================================

function phase1_version_update
    set -l new_ver $argv[1]
    
    log_phase "1. Version Update"
    
    set -l current_ver (get_current_version)
    _blue; echo -n "[INFO] "; _reset; echo -n "Current version: "; _bold; echo $current_ver; _reset
    _blue; echo -n "[INFO] "; _reset; echo -n "New version: "; _bold; echo $new_ver; _reset
    
    # Step 1.1: Update Cargo.toml
    log_step "Updating Cargo.toml"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would update version in Cargo.toml from $current_ver to $new_ver"
    else
        sed -i "s/^version = \"$current_ver\"/version = \"$new_ver\"/" "$PACSEA_DIR/Cargo.toml"
        if test $status -eq 0
            log_success "Updated Cargo.toml"
        else
            log_error "Failed to update Cargo.toml"
            return 1
        end
    end
    
    # Step 1.2: Run cargo check to update Cargo.lock
    log_step "Updating Cargo.lock"
    
    cd "$PACSEA_DIR"
    dry_run_cmd "cargo check"
    if test $status -eq 0
        log_success "Cargo.lock updated"
    else
        log_error "cargo check failed"
        return 1
    end
    
    return 0
end

# ============================================================================
# Phase 2: Documentation
# ============================================================================

function phase2_documentation
    set -l new_ver $argv[1]
    set -l old_ver $argv[2]
    
    log_phase "2. Documentation"
    
    # Step 2.1: Generate release notes with Cursor
    log_step "Generate Release Notes"
    _blue; echo -n "[INFO] "; _reset; echo -n "Please run: "; _bold; echo "/release-new $new_ver"; _reset
    
    set -l release_file "$PACSEA_DIR/dev/RELEASES/RELEASE_v$new_ver.md"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would wait for release notes generation"
    else
        wait_for_user "After completing /release-new in Cursor, press Enter..."
        
        # Verify release file was created
        if not test -f "$release_file"
            log_warn "Release file not found at: $release_file"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        else
            log_success "Release file created: $release_file"
        end
    end
    
    # Step 2.2: Update CHANGELOG.md
    update_changelog "$new_ver"
    
    # Step 2.3: Auto-generate announcement from release file
    log_step "Auto-generate Announcement"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would generate announcement from release file"
    else
        if test -f "$release_file"
            generate_announcement "$release_file" "$new_ver"
        else
            log_warn "Skipping announcement generation (no release file)"
        end
    end
    
    # Step 2.4: Run update_version_announcement.py
    log_step "Update Version Announcement in Code"
    
    set -l announcement_file "$PACSEA_DIR/dev/ANNOUNCEMENTS/version_announcement_content.md"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would run update_version_announcement.py"
    else
        if test -f "$announcement_file"
            set -l announcement_content (cat "$announcement_file")
            python3 "$PACSEA_DIR/dev/scripts/update_version_announcement.py" \
                "$new_ver" \
                "Version $new_ver" \
                --file "$announcement_file"
            
            if test $status -eq 0
                log_success "Announcement updated in code"
            else
                log_error "Failed to update announcement"
                if not confirm_continue "Continue anyway?"
                    return 1
                end
            end
        else
            log_warn "Announcement file not found, skipping..."
        end
    end
    
    # Step 2.5: README update with Cursor
    log_step "Update README"
    _blue; echo -n "[INFO] "; _reset; echo -n "Please run: "; _bold; echo "/readme-update"; _reset
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would wait for README update"
    else
        wait_for_user "After completing /readme-update in Cursor, press Enter..."
        log_success "README update complete"
    end
    
    # Step 2.6: Wiki update with Cursor
    log_step "Update Wiki"
    _blue; echo -n "[INFO] "; _reset; echo -n "Please run: "; _bold; echo "/wiki-update"; _reset
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would wait for wiki update"
    else
        wait_for_user "After completing /wiki-update in Cursor, press Enter..."
        log_success "Wiki update complete"
    end
    
    # Step 2.7: Update SECURITY.md if major/minor version changed
    if is_major_or_minor_change "$old_ver" "$new_ver"
        log_step "Update SECURITY.md"
        update_security_md "$new_ver"
    else
        log_info "Skipping SECURITY.md update (patch release only)"
    end
    
    return 0
end

function generate_announcement
    set -l release_file $argv[1]
    set -l ver $argv[2]
    set -l output_file "$PACSEA_DIR/dev/ANNOUNCEMENTS/version_announcement_content.md"
    
    # Extract the full "## What's New" body from dev/RELEASES/RELEASE_v*.md: every line after
    # "## What's New" until the next level-2 heading (## Technical Details, ## Full Changelog, …).
    # Preserves ### headings, **bold** group titles, and all bullets — no length or count caps.
    # Note: awk variable must not be named `in` (reserved).
    log_info "Extracting full ## What's New section from release file..."
    
    set -l body_lines (
        awk '/^##[[:space:]]+What/{sec=1;next} sec&&/^##[[:space:]]/{exit} sec{print}' "$release_file"
    )
    
    while test (count $body_lines) -gt 0; and test -z "$body_lines[1]"
        set --erase body_lines[1]
    end
    while test (count $body_lines) -gt 0; and test -z "$body_lines[-1]"
        set --erase body_lines[-1]
    end
    
    if test (count $body_lines) -eq 0
        log_warn "No content found under ## What's New in $release_file — wrote header only; edit $output_file if needed"
    end
    
    set -l tmp_output (mktemp)
    printf '%s\n' "## What's New" "" > "$tmp_output"
    for line in $body_lines
        printf '%s\n' "$line" >> "$tmp_output"
    end
    printf '%s\n' "" >> "$tmp_output"
    
    set -l char_count (wc -c < "$tmp_output" | string trim)
    if test $char_count -gt 4000
        log_info "Announcement is long ($char_count bytes); shorten $output_file if the startup modal feels crowded"
    end
    
    # Move to output file
    mv "$tmp_output" "$output_file"
    log_success "Generated announcement ($char_count bytes) at: $output_file"
    
    # Show preview
    echo
    _cyan; echo "--- Announcement Preview ---"; _reset
    cat "$output_file"
    _cyan; echo "--- End Preview ---"; _reset
    echo
    
    if not confirm_continue "Accept this announcement?"
        log_info "Please edit the file manually..."
        wait_for_user "Press Enter after editing $output_file..."
    end
end

# ============================================================================
# Phase 3: PKGBUILD Updates
# ============================================================================

function apply_pkgrel_to_pkgbuild
    set -l pkgbuild $argv[1]
    set -l mode $argv[2]
    switch $mode
        case reset
            sed -i 's/^pkgrel=.*/pkgrel=1/' "$pkgbuild"
        case keep
            true
        case bump
            set -l line (grep -m1 -E '^pkgrel=[0-9]+' "$pkgbuild" 2>/dev/null | string trim)
            if test -z "$line"
                log_error "Could not read numeric pkgrel from $pkgbuild (needed for bump)"
                return 1
            end
            set -l current (string replace -r '^pkgrel=' '' $line)
            if not string match -qr '^[0-9]+$' -- $current
                log_error "Could not read numeric pkgrel from $pkgbuild (needed for bump)"
                return 1
            end
            set -l next (math $current + 1)
            sed -i "s/^pkgrel=.*/pkgrel=$next/" "$pkgbuild"
        case '*'
            log_error "Invalid PKGREL_MODE: $mode (expected reset, keep, or bump)"
            return 1
    end
end

function phase3_dry_run_pkgrel_msg
    switch $PKGREL_MODE
        case reset
            log_info "[DRY-RUN] Would set pkgrel to 1"
        case keep
            log_info "[DRY-RUN] Would leave pkgrel unchanged"
        case bump
            log_info "[DRY-RUN] Would bump pkgrel by 1"
    end
end

function prompt_pkgrel_mode_interactive_if_needed
    if test "$PKGREL_FROM_CLI" = true
        return 0
    end
    if test -t 0
        echo
        _cyan; echo "AUR PKGBUILD: how should pkgrel change after pkgver is set?"; _reset
        echo "  1) reset — pkgrel=1 (new version release)"
        echo "  2) keep  — leave pkgrel as-is"
        echo "  3) bump  — pkgrel +1 (same pkgver, packaging-only change)"
        while true
            _cyan; echo -n "Choose [1-3] (default 1): "; _reset
            read -l choice
            switch $choice
                case '' 1
                    set -g PKGREL_MODE reset
                    break
                case 2
                    set -g PKGREL_MODE keep
                    break
                case 3
                    set -g PKGREL_MODE bump
                    break
                case '*'
                    log_warn "Enter 1, 2, or 3"
            end
        end
    else
        set -g PKGREL_MODE reset
        log_info "Non-interactive stdin: using AUR pkgrel mode reset (pass --pkgrel keep|bump|reset to set explicitly)"
    end
end

function phase3_pkgbuild_updates
    set -l new_ver $argv[1]
    
    log_phase "3. PKGBUILD Updates"
    
    # Step 3.1: Update pacsea-bin PKGBUILD
    log_step "Update pacsea-bin PKGBUILD"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would update pkgver to $new_ver in $AUR_BIN_DIR/PKGBUILD"
        phase3_dry_run_pkgrel_msg
    else
        if test -f "$AUR_BIN_DIR/PKGBUILD"
            sed -i "s/^pkgver=.*/pkgver=$new_ver/" "$AUR_BIN_DIR/PKGBUILD"
            apply_pkgrel_to_pkgbuild "$AUR_BIN_DIR/PKGBUILD" "$PKGREL_MODE"
            or return 1
            log_success "Updated $AUR_BIN_DIR/PKGBUILD (pkgrel mode: $PKGREL_MODE)"
        else
            log_error "PKGBUILD not found at $AUR_BIN_DIR/PKGBUILD"
            return 1
        end
    end
    
    # Step 3.2: Update pacsea-git PKGBUILD
    log_step "Update pacsea-git PKGBUILD"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would update pkgver to $new_ver in $AUR_GIT_DIR/PKGBUILD"
        phase3_dry_run_pkgrel_msg
        log_info "[DRY-RUN] Would remove git commit suffixes"
    else
        if test -f "$AUR_GIT_DIR/PKGBUILD"
            sed -i "s/^pkgver=.*/pkgver=$new_ver/" "$AUR_GIT_DIR/PKGBUILD"
            apply_pkgrel_to_pkgbuild "$AUR_GIT_DIR/PKGBUILD" "$PKGREL_MODE"
            or return 1
            log_success "Updated $AUR_GIT_DIR/PKGBUILD (pkgrel mode: $PKGREL_MODE)"
        else
            log_error "PKGBUILD not found at $AUR_GIT_DIR/PKGBUILD"
            return 1
        end
    end
    
    log_success "PKGBUILD updates complete"
    return 0
end

# ============================================================================
# Phase 4: Build and Release
# ============================================================================

function phase4_build_release
    set -l new_ver $argv[1]
    
    log_phase "4. Build and Release"
    
    cd "$PACSEA_DIR"
    
    # Step 4.1: Run cargo-dev (tests/checks)
    log_step "Running cargo-dev (tests and checks)"
    
    dry_run_cmd "cargo-dev"
    if test $status -ne 0
        log_error "cargo-dev failed"
        if not confirm_continue "Continue despite cargo-dev failure?"
            return 1
        end
    else
        log_success "cargo-dev passed"
    end
    
    # Step 4.2: Build release binary
    log_step "Building release binary"
    
    dry_run_cmd "cargo build --release"
    if test $status -ne 0
        log_error "cargo build --release failed"
        return 1
    end
    log_success "Release binary built"
    
    # Step 4.3: Commit and push all changes
    log_step "Committing and pushing changes"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would commit all changes with message: Release v$new_ver"
        log_info "[DRY-RUN] Would push to origin"
    else
        cd "$PACSEA_DIR"
        git add -A
        git commit -m "Release v$new_ver"
        if test $status -eq 0
            log_success "Changes committed"
        else
            log_warn "Nothing to commit or commit failed"
        end
        
        git push origin
        if test $status -eq 0
            log_success "Changes pushed to origin"
        else
            log_error "Failed to push changes"
            return 1
        end
    end
    
    # Step 4.4: Create git tag
    log_step "Creating git tag"
    
    set -l tag "v$new_ver"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would create annotated tag: $tag (message: Release $tag, no editor)"
    else
        # Check if tag already exists
        if git tag -l | grep -q "^$tag\$"
            log_warn "Tag $tag already exists"
            if confirm_continue "Delete and recreate tag?"
                git tag -d "$tag"
                git push origin --delete "$tag" 2>/dev/null
            else
                log_info "Skipping tag creation"
            end
        end
        # -m avoids $EDITOR: release log uses tee on stdout; editors break without a real TTY.
        git tag -m "Release $tag" "$tag"
        if test $status -eq 0
            log_success "Created tag: $tag"
        else
            log_error "Failed to create tag"
            return 1
        end
    end
    
    # Step 4.5: Push tag to GitHub
    log_step "Pushing tag to GitHub"
    
    dry_run_cmd "git push origin $tag"
    if test $status -eq 0
        log_success "Tag pushed to GitHub"
    else
        log_error "Failed to push tag"
        return 1
    end
    
    # Step 4.6: GitHub release via Actions only (no gh release create — avoids race with release.yml)
    log_step "GitHub Release (Actions workflow)"
    
    set -l release_file "$PACSEA_DIR/dev/RELEASES/RELEASE_v$new_ver.md"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would push tag $tag; skip gh release create (workflow publishes release + assets)"
        log_info "[DRY-RUN] Workflow: .github/workflows/release.yml"
        if is_prerelease_version "$new_ver"
            log_info "[DRY-RUN] Workflow marks prerelease when major < 1"
        end
    else
        log_info "Skipping local gh release create to avoid racing .github/workflows/release.yml (softprops/action-gh-release)."
        log_info "The Release workflow publishes notes from dev/RELEASES/ when the file exists, uploads binaries, and marks prerelease when major < 1."
        if test -f "$release_file"
            log_success "Release notes file present for CI: $release_file"
        else
            log_warn "Release notes file missing: $release_file — workflow will fall back to tag message or default body."
        end
        log_info "Monitor: https://github.com/Firstp1ck/Pacsea/actions (workflow: Release)"
    end

    # Step 4.7: Verify crates.io publish (dry-run)
    log_step "Verifying crates.io publish (dry-run)"
    
    dry_run_cmd "cargo publish --dry-run"
    if test $status -ne 0
        log_error "cargo publish --dry-run failed"
        return 1
    end
    log_success "crates.io publish verification passed"

    # Step 4.8: Publish to crates.io
    log_step "Publishing to crates.io"

    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would run 'cargo publish' to publish to crates.io"
    else
        cd "$PACSEA_DIR"
        cargo publish

        if test $status -eq 0
            log_success "Published to crates.io"
        else
            log_error "Failed to publish to crates.io"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        end
    end

    return 0
end

# ============================================================================
# Phase 5: AUR Update
# ============================================================================

function phase5_aur_update
    set -l new_ver $argv[1]
    
    log_phase "5. AUR Update"
    
    # Step 5.1: Change to pacsea-bin directory
    log_step "Updating AUR SHA sums"
    
    log_warn "Wait for GitHub Action 'release' to finish uploading the binary!"
    log_info "Check: https://github.com/Firstp1ck/Pacsea/actions"
    wait_for_user "Press Enter when GitHub Action has completed..."
    
    # Verify the binary is actually downloadable before running update-sha.
    set -l tag "v$new_ver"

    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would verify release asset availability: $tag/$RELEASE_ASSET_X86_64"
        log_info "[DRY-RUN] Would verify release asset availability: $tag/$RELEASE_ASSET_AARCH64"
    else
        wait_for_release_asset "$tag" "$RELEASE_ASSET_X86_64"
        if test $status -ne 0
            if not confirm_continue "Release asset is not ready yet. Continue anyway?"
                return 1
            end
        end
        wait_for_release_asset "$tag" "$RELEASE_ASSET_AARCH64"
        if test $status -ne 0
            if not confirm_continue "aarch64 release asset is not ready yet. Continue anyway?"
                return 1
            end
        end
    end
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would change to $AUR_BIN_DIR"
        log_info "[DRY-RUN] Would run update-sha"
    else
        cd "$AUR_BIN_DIR"
        log_info "Changed to: $AUR_BIN_DIR"
        log_info "Running update-sha (interactive)..."
        
        set -l pkgbuild_file "$AUR_BIN_DIR/PKGBUILD"
        set -l sha_before (extract_first_sha256 "$pkgbuild_file")
        if test -n "$sha_before"
            log_info "Current SHA before update-sha: $sha_before"
        else
            log_warn "Could not parse existing SHA from $pkgbuild_file"
        end
        
        # Run update-sha - this is interactive
        update-sha
        
        if test $status -eq 0
            set -l sha_after (extract_first_sha256 "$pkgbuild_file")
            if test -n "$sha_after"
                log_info "SHA after update-sha: $sha_after"
            else
                log_warn "Could not parse SHA after update-sha from $pkgbuild_file"
            end
            
            if test -n "$sha_before"; and test -n "$sha_after"; and test "$sha_before" = "$sha_after"
                log_warn "SHA did not change after update-sha"
                if not confirm_continue "SHA unchanged. Continue anyway?"
                    return 1
                end
            else
                log_success "SHA sums updated"
            end
        else
            log_warn "update-sha may have failed or was cancelled"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        end
    end
    
    # Step 5.2: Push pacsea-bin to AUR
    log_step "Pushing pacsea-bin to AUR"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would run aur-push in $AUR_BIN_DIR"
    else
        cd "$AUR_BIN_DIR"
        log_info "Running aur-push in $AUR_BIN_DIR..."
        
        aur-push
        
        if test $status -eq 0
            log_success "Pushed pacsea-bin to AUR"
        else
            log_warn "aur-push may have failed"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        end
    end
    
    # Step 5.3: Push pacsea-git to AUR
    log_step "Pushing pacsea-git to AUR"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would run aur-push in $AUR_GIT_DIR"
    else
        cd "$AUR_GIT_DIR"
        log_info "Running aur-push in $AUR_GIT_DIR..."
        
        aur-push
        
        if test $status -eq 0
            log_success "Pushed pacsea-git to AUR"
        else
            log_warn "aur-push may have failed"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        end
    end
    
    # Step 5.4: Sync PKGBUILDs back to Pacsea repo
    log_step "Syncing PKGBUILDs to Pacsea repo"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would copy $AUR_BIN_DIR/PKGBUILD to $PACSEA_DIR/PKGBUILD-bin"
        log_info "[DRY-RUN] Would copy $AUR_GIT_DIR/PKGBUILD to $PACSEA_DIR/PKGBUILD-git"
        log_info "[DRY-RUN] Would commit and push PKGBUILD changes to Pacsea repo"
    else
        cp "$AUR_BIN_DIR/PKGBUILD" "$PACSEA_DIR/PKGBUILD-bin"
        if test $status -eq 0
            log_success "Copied PKGBUILD-bin"
        else
            log_error "Failed to copy PKGBUILD-bin"
        end
        
        cp "$AUR_GIT_DIR/PKGBUILD" "$PACSEA_DIR/PKGBUILD-git"
        if test $status -eq 0
            log_success "Copied PKGBUILD-git"
        else
            log_error "Failed to copy PKGBUILD-git"
        end
        
        # Commit and push PKGBUILD changes
        cd "$PACSEA_DIR"
        git add PKGBUILD-bin PKGBUILD-git
        git commit -m "Update PKGBUILDs for v$new_ver"
        if test $status -eq 0
            log_success "PKGBUILD changes committed"
        else
            log_warn "PKGBUILD commit failed or nothing to commit"
        end
        
        git push origin
        if test $status -eq 0
            log_success "PKGBUILD changes pushed to origin"
        else
            log_error "Failed to push PKGBUILD changes"
            if not confirm_continue "Continue anyway?"
                return 1
            end
        end
    end
    
    # Step 5.5: Push wiki changes
    log_step "Pushing Wiki Changes"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would commit and push wiki changes"
    else
        if test -d "$WIKI_DIR"
            cd "$WIKI_DIR"
            
            # Check if there are changes to commit
            set -l wiki_status (git status --porcelain)
            if test -n "$wiki_status"
                git add -A
                git commit -m "Update wiki for v$new_ver"
                if test $status -eq 0
                    log_success "Wiki changes committed"
                else
                    log_warn "Wiki commit failed or nothing to commit"
                end
                
                git push origin
                if test $status -eq 0
                    log_success "Wiki pushed to origin"
                else
                    log_error "Failed to push wiki"
                    if not confirm_continue "Continue anyway?"
                        return 1
                    end
                end
            else
                log_info "No wiki changes to commit"
            end
        else
            log_warn "Wiki directory not found: $WIKI_DIR"
        end
    end
    
    return 0
end

# ============================================================================
# Prerequisites Check
# ============================================================================

function check_prerequisites_phase5_only
    log_info "Checking prerequisites (phase 5 only)..."

    set -l missing

    for cmd in git curl
        if not command -q $cmd
            set missing $missing $cmd
        end
    end

    if test -n "$missing"
        log_error "Missing required commands: $missing"
        return 1
    end

    if not test -d "$PACSEA_DIR"
        log_error "Pacsea directory not found: $PACSEA_DIR"
        return 1
    end

    if not test -f "$AUR_BIN_DIR/PKGBUILD"
        log_error "PKGBUILD not found at $AUR_BIN_DIR/PKGBUILD"
        return 1
    end

    if not test -f "$AUR_GIT_DIR/PKGBUILD"
        log_error "PKGBUILD not found at $AUR_GIT_DIR/PKGBUILD"
        return 1
    end

    if not functions -q update-sha
        log_warn "Fish function 'update-sha' not found (required for phase 5)"
    end

    if not functions -q aur-push
        log_warn "Fish function 'aur-push' not found (required for phase 5)"
    end

    log_success "Phase 5 prerequisites met"
    return 0
end

function check_prerequisites
    log_info "Checking prerequisites..."
    
    set -l missing ""
    
    # Check for required commands
    if not command -q cursor
        set missing $missing "cursor"
    end
    
    if not command -q cargo
        set missing $missing "cargo"
    end
    
    if not command -q git
        set missing $missing "git"
    end
    
    if not command -q python3
        set missing $missing "python3"
    end
    
    # Check for fish functions
    if not functions -q cargo-dev
        log_warn "Fish function 'cargo-dev' not found"
    end
    
    if not functions -q update-sha
        log_warn "Fish function 'update-sha' not found"
    end
    
    if not functions -q aur-push
        log_warn "Fish function 'aur-push' not found"
    end
    
    if test -n "$missing"
        log_error "Missing required commands: $missing"
        return 1
    end
    
    # Check directories exist
    if not test -d "$PACSEA_DIR"
        log_error "Pacsea directory not found: $PACSEA_DIR"
        return 1
    end
    
    if not test -d "$AUR_BIN_DIR"
        log_error "AUR bin directory not found: $AUR_BIN_DIR"
        return 1
    end
    
    if not test -d "$AUR_GIT_DIR"
        log_error "AUR git directory not found: $AUR_GIT_DIR"
        return 1
    end
    
    log_success "All prerequisites met"
    return 0
end

# ============================================================================
# Pre-flight Checks
# ============================================================================

function check_preflight
    log_info "Running pre-flight checks..."
    
    cd "$PACSEA_DIR"
    
    # Check if on main branch
    set -l current_branch (git branch --show-current)
    if test "$current_branch" != "main"
        log_error "Not on main branch (current: $current_branch)"
        if not confirm_continue "Continue on branch '$current_branch'?"
            return 1
        end
    else
        log_success "On main branch"
    end
    
    # Check for clean working directory
    set -l git_status (git status --porcelain)
    if test -n "$git_status"
        log_error "Working directory is not clean"
        log_info "Uncommitted changes:"
        git status --short
        echo
        if not confirm_continue "Continue with uncommitted changes?"
            return 1
        end
    else
        log_success "Working directory is clean"
    end
    
    return 0
end

# ============================================================================
# SECURITY.md Update
# ============================================================================

function update_security_md
    set -l new_ver $argv[1]
    set -l security_file "$PACSEA_DIR/SECURITY.md"
    
    log_step "Updating SECURITY.md"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would update SECURITY.md with new version $new_ver"
        return 0
    end
    
    if not test -f "$security_file"
        log_error "SECURITY.md not found at: $security_file"
        return 1
    end
    
    # Parse version to get major.minor
    set -l ver_parts (string split '.' $new_ver)
    set -l major $ver_parts[1]
    set -l minor $ver_parts[2]
    set -l major_minor "$major.$minor"
    
    # Create temporary file
    set -l tmp_file (mktemp)
    
    # Read file and process line by line
    set -l in_table false
    set -l table_updated false
    set -l header_written false
    set -l separator_written false
    
    while read -l line
        # Detect the start of the version table
        if string match -r -- '^\|\s*Version\s*\|\s*Supported' "$line"
            set in_table true
            set header_written false
            set separator_written false
            echo "$line" >> "$tmp_file"
            set header_written true
            continue
        end
        
        # Handle table separator line
        if test "$in_table" = true; and string match -r -- '^\|\s*-' "$line"
            if not test "$separator_written" = true
                echo "$line" >> "$tmp_file"
                set separator_written true
                # Add new version row after separator
                echo "| $major_minor.x   | :white_check_mark: |" >> "$tmp_file"
                set table_updated true
            end
            continue
        end
        
        # Handle table rows
        if test "$in_table" = true
            if string match -r -- '^\|\s*<' "$line"
                # This is the "< X.Y.Z" line - update it
                echo "| < $major_minor.0   | :x:                |" >> "$tmp_file"
                continue
            else if string match -r -- '^\|\s*[0-9]' "$line"
                # Another version row - skip old version entries
                continue
            else if test -z (string trim "$line")
                # Empty line - end of table
                set in_table false
                echo "$line" >> "$tmp_file"
                continue
            else if string match -r -- '^##' "$line"
                # New section - end of table
                set in_table false
                echo "" >> "$tmp_file"
                echo "$line" >> "$tmp_file"
                continue
            else if not string match -r -- '^\|' "$line"
                # Not a table line anymore
                set in_table false
                echo "$line" >> "$tmp_file"
                continue
            end
        end
        
        # Write line as-is if not in table or not a table row
        echo "$line" >> "$tmp_file"
    end < "$security_file"
    
    # Replace original file
    mv "$tmp_file" "$security_file"
    
    if test "$table_updated" = true
        log_success "SECURITY.md updated: $major_minor.x is now supported"
    else
        log_warn "Could not find version table in SECURITY.md"
        return 1
    end
    
    return 0
end

# ============================================================================
# CHANGELOG Update
# ============================================================================

function update_changelog
    set -l new_ver $argv[1]
    set -l changelog_file "$PACSEA_DIR/CHANGELOG.md"
    set -l release_file "$PACSEA_DIR/dev/RELEASES/RELEASE_v$new_ver.md"
    
    log_step "Updating CHANGELOG.md"
    
    if test "$DRY_RUN" = true
        log_info "[DRY-RUN] Would update CHANGELOG.md with release notes"
        return 0
    end
    
    # Create CHANGELOG.md if it doesn't exist
    if not test -f "$changelog_file"
        log_info "Creating CHANGELOG.md..."
        echo "# Changelog

All notable changes to Pacsea will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

---
" > "$changelog_file"
    end
    
    # Check if release file exists
    if not test -f "$release_file"
        log_warn "Release file not found: $release_file"
        log_warn "Skipping CHANGELOG update"
        return 0
    end
    
    # Get current date
    set -l release_date (date +%Y-%m-%d)
    
    # Create a temporary file for the new changelog
    set -l tmp_file (mktemp)
    
    # Check if this version already exists
    set -l existing_version_line 0
    set -l line_num 0
    while read -l line
        set line_num (math $line_num + 1)
        if string match -r -- '^##\s*\[' "$line"
            if string match -qr -- "\[$new_ver\]" "$line"
                set existing_version_line $line_num
                break
            end
        end
    end < "$changelog_file"
    
    if test $existing_version_line -gt 0
        # Version exists - replace it in place
        log_info "Version $new_ver already exists, replacing in place..."
        
        # Find where the version entry ends (next --- separator or next version entry)
        set -l version_start $existing_version_line
        set -l version_end 0
        set -l line_num 0
        set -l in_version_section false
        set -l found_start false
        
        while read -l line
            set line_num (math $line_num + 1)
            
            # Check if we've reached the start of the version entry
            if test $line_num -eq $version_start
                set found_start true
                set in_version_section true
                continue
            end
            
            # If we're in the version section, look for the end
            if test "$in_version_section" = true
                # End at next --- separator (but not the one right after the version header)
                if string match -qr -- '^---$' "$line"
                    if test $line_num -gt (math $version_start + 2)
                        set version_end $line_num
                        break
                    end
                end
                # Or end at next version entry
                if string match -r -- '^##\s*\[' "$line"
                    set version_end $line_num
                    break
                end
            end
        end < "$changelog_file"
        
        # If we didn't find an end, use end of file
        if test $version_end -eq 0
            set version_end (wc -l < "$changelog_file" | string trim)
            set version_end (math $version_end + 1)
        end
        # tail -n +N requires N >= 1; avoid "Negative number not allowed in window=N"
        if test $version_end -lt 1
            set version_end 1
        end
        
        # Write everything before the version entry
        if test $version_start -gt 1
            head -n (math $version_start - 1) "$changelog_file" > "$tmp_file"
        else
            touch "$tmp_file"
        end
        
        # Add the new version entry
        echo "## [$new_ver] - $release_date" >> "$tmp_file"
        echo "" >> "$tmp_file"
        cat "$release_file" >> "$tmp_file"
        echo "" >> "$tmp_file"
        echo "---" >> "$tmp_file"
        echo "" >> "$tmp_file"
        
        # Append everything after the old version entry
        tail -n +$version_end "$changelog_file" >> "$tmp_file"
    else
        # Version doesn't exist - add it to the top
        log_info "Version $new_ver not found, adding to the top..."
        
        # Find the first version entry (## [version])
        set -l first_version_line (grep -n '^##\s*\[.*\]' "$changelog_file" | head -1 | cut -d: -f1)
        # tail -n +N requires N >= 1; avoid "Negative number not allowed in window=N"
        if test -n "$first_version_line"; and test $first_version_line -lt 1
            set first_version_line 1
        end
        
        if test -n "$first_version_line"; and test $first_version_line -gt 1
            # Write everything before the first version entry (header if exists)
            head -n (math $first_version_line - 1) "$changelog_file" > "$tmp_file"
            
            # Add new version entry
            echo "## [$new_ver] - $release_date" >> "$tmp_file"
            echo "" >> "$tmp_file"
            
            # Append release content (preserving newlines)
            cat "$release_file" >> "$tmp_file"
            
            # Add separator
            echo "" >> "$tmp_file"
            echo "---" >> "$tmp_file"
            echo "" >> "$tmp_file"
            
            # Append rest of changelog (starting from first version entry)
            tail -n +$first_version_line "$changelog_file" >> "$tmp_file"
        else if test -n "$first_version_line"
            # First version is at line 1, just prepend new entry
            echo "## [$new_ver] - $release_date" > "$tmp_file"
            echo "" >> "$tmp_file"
            cat "$release_file" >> "$tmp_file"
            echo "" >> "$tmp_file"
            echo "---" >> "$tmp_file"
            echo "" >> "$tmp_file"
            cat "$changelog_file" >> "$tmp_file"
        else
            # No version entry found, prepend new entry at the very top
            echo "## [$new_ver] - $release_date" > "$tmp_file"
            echo "" >> "$tmp_file"
            cat "$release_file" >> "$tmp_file"
            echo "" >> "$tmp_file"
            echo "---" >> "$tmp_file"
            echo "" >> "$tmp_file"
            cat "$changelog_file" >> "$tmp_file"
        end
    end
    
    # Replace original file
    mv "$tmp_file" "$changelog_file"
    
    log_success "CHANGELOG.md updated"
    return 0
end

# ============================================================================
# Main Function
# ============================================================================

function main
    set -l new_version ""
    set -l i 1
    
    while test $i -le (count $argv)
        set -l arg $argv[$i]
        switch $arg
            case '--dry-run'
                set DRY_RUN true
                log_warn "DRY RUN MODE - No changes will be made"
            case '--from-phase'
                set i (math $i + 1)
                if test $i -gt (count $argv)
                    log_error "--from-phase requires a phase number (only 5 is supported)"
                    return 1
                end
                set -l ph $argv[$i]
                if test "$ph" != 5
                    log_error "Unsupported --from-phase value: $ph (only 5 is supported)"
                    return 1
                end
                set -g START_FROM_PHASE 5
            case '--pkgrel'
                set i (math $i + 1)
                if test $i -gt (count $argv)
                    log_error "--pkgrel requires an argument: reset, keep, or bump"
                    return 1
                end
                set -g PKGREL_MODE $argv[$i]
                set -g PKGREL_FROM_CLI true
            case '-h' '--help'
                echo "Usage: release.fish [--dry-run] [--from-phase 5] [--pkgrel MODE] [version]"
                echo
                echo "Options:"
                echo "  --dry-run        Preview all changes without executing them"
                echo "  --from-phase 5   Run only phase 5 (AUR SHA sums, AUR pushes, PKGBUILD sync, wiki); skips phases 1–4"
                echo "  --pkgrel MODE    AUR pkgrel after pkgver update: reset, keep, or bump (omit = prompt if TTY); ignored with --from-phase 5"
                echo "  -h, --help       Show this help message"
                echo
                echo "If version is not provided, you will be prompted to enter it."
                return 0
            case '*'
                if string match -q -- '--*' "$arg"
                    log_error "Unknown option: $arg"
                    return 1
                end
                if test -z "$new_version"
                    set new_version $arg
                else
                    log_error "Unexpected argument: $arg"
                    return 1
                end
        end
        set i (math $i + 1)
    end
    
    if test "$START_FROM_PHASE" != 5; and test "$PKGREL_FROM_CLI" = true
        switch $PKGREL_MODE
            case reset keep bump
                true
            case '*'
                log_error "Invalid --pkgrel value: $PKGREL_MODE (use reset, keep, or bump)"
                return 1
        end
    end

    if test "$START_FROM_PHASE" = 5; and test "$PKGREL_FROM_CLI" = true
        log_warn "--pkgrel is ignored when using --from-phase 5"
    end
    
    # Print banner
    echo
    _bold_cyan; echo "╔════════════════════════════════════════════════════════════════════════╗"; _reset
    _bold_cyan; echo "║                    PACSEA RELEASE AUTOMATION                          ║"; _reset
    _bold_cyan; echo "╚════════════════════════════════════════════════════════════════════════╝"; _reset
    echo
    
    if test "$START_FROM_PHASE" = 5
        check_prerequisites_phase5_only
        if test $status -ne 0
            return 1
        end
        log_info "Skipping preflight (branch/clean tree); --from-phase 5 runs AUR/wiki steps only."
    else
        check_prerequisites
        if test $status -ne 0
            return 1
        end

        check_preflight
        if test $status -ne 0
            return 1
        end
    end
    
    # Get version if not provided
    if test -z "$new_version"
        set -l current (get_current_version)
        if test "$DRY_RUN" = true
            set new_version $current
            log_info "DRY-RUN: using current Cargo.toml version: $new_version"
        else
            _cyan; echo -n "Enter new version (current: $current): "; _reset
            read new_version
        end
    end
    
    # Validate version
    if not validate_semver "$new_version"
        log_error "Invalid version format: $new_version (expected: X.Y.Z)"
        return 1
    end
    
    if test "$START_FROM_PHASE" != 5
        prompt_pkgrel_mode_interactive_if_needed
        or return 1

        switch $PKGREL_MODE
            case reset keep bump
                true
            case '*'
                log_error "Invalid pkgrel mode: $PKGREL_MODE"
                return 1
        end
    end

    # Confirm before starting
    echo
    _blue; echo -n "[INFO] "; _reset; echo -n "Release version: "; _bold; echo $new_version; _reset
    _blue; echo -n "[INFO] "; _reset; echo -n "Current version: "; _bold; echo (get_current_version); _reset
    if test "$START_FROM_PHASE" = 5
        _blue; echo -n "[INFO] "; _reset; echo -n "Mode: "; _bold; echo "phase 5 only (AUR / wiki)"; _reset
    else
        _blue; echo -n "[INFO] "; _reset; echo -n "AUR pkgrel mode: "; _bold; echo $PKGREL_MODE; _reset
    end
    echo

    if test "$START_FROM_PHASE" = 5
        if not confirm_continue "Start phase 5 (AUR / wiki update) for version $new_version?"
            log_info "Cancelled"
            return 0
        end
    else
        if not confirm_continue "Start release process?"
            log_info "Release cancelled"
            return 0
        end
    end

    if test "$START_FROM_PHASE" = 5
        phase5_aur_update "$new_version"
        or return 1
    else
        set -l old_version (get_current_version)

        phase1_version_update "$new_version"
        or return 1

        phase2_documentation "$new_version" "$old_version"
        or return 1

        phase3_pkgbuild_updates "$new_version"
        or return 1

        phase4_build_release "$new_version"
        or return 1

        phase5_aur_update "$new_version"
        or return 1
    end

    # Final summary
    echo
    _bold_green; echo "╔════════════════════════════════════════════════════════════════════════╗"; _reset
    if test "$START_FROM_PHASE" = 5
        _bold_green; echo "║              PHASE 5 (AUR / WIKI) COMPLETE                            ║"; _reset
    else
        _bold_green; echo "║                    RELEASE COMPLETE! 🎉                               ║"; _reset
    end
    _bold_green; echo "╚════════════════════════════════════════════════════════════════════════╝"; _reset
    echo
    if test "$START_FROM_PHASE" = 5
        log_success "Phase 5 finished for version $new_version"
    else
        log_success "Version $new_version has been released!"
    end
    echo
    log_info "Don't forget to verify:"
    echo "  • GitHub release: https://github.com/Firstp1ck/Pacsea/releases"
    echo "  • GitHub Action uploaded the binary"
    echo "  • AUR packages are updated"
    echo
    
    return 0
end

# Run main
main $argv

