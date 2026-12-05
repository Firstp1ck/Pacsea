#!/usr/bin/env bash
# Sourced by release.sh: explicit unattended execution with no failure overrides.

# Validate operator inputs before any version, recipe or publication changes.
validate_unattended_release() {
  local version="${1}" directory variable remote_status tree_status repository_root
  validate_semver "${version}" || {
    log_error "--yes requires an explicit version (X.Y.Z)."
    return 1
  }
  [[ "${ASSET_TIMEOUT_SECONDS}" =~ ^(0|[1-9][0-9]*)$ && "${ASSET_POLL_INTERVAL_SECONDS}" =~ ^[1-9][0-9]*$ ]] || {
    log_error "Asset timeout must be a nonnegative integer; poll interval must be positive."
    return 1
  }
  [[ "${RELEASE_REPO}" =~ ^[[:alnum:]_.-]+/[[:alnum:]_.-]+$ ]] || {
    log_error "PACSEA_RELEASE_REPO must be OWNER/REPO."
    return 1
  }
  PKGREL_MODE="${PKGREL_MODE:-reset}"
  case "${PKGREL_MODE}" in
    reset|keep|bump) ;;
    *) log_error "Invalid --pkgrel mode: ${PKGREL_MODE}"; return 1 ;;
  esac
  for variable in AUR_BIN_DIR AUR_GIT_DIR; do
    directory="$(expand_tilde "${!variable}")"
    [[ -d "${directory}" && -f "${directory}/PKGBUILD" ]] || {
      log_error "Set PACSEA_${variable} to a clone containing PKGBUILD: ${directory}"
      return 1
    }
    directory="$(realpath "${directory}")" || return 1
    printf -v "${variable}" '%s' "${directory}"
  done
  [[ "${DRY_RUN}" == true ]] && return 0
  local -a repositories=("${PACSEA_DIR}" "${AUR_BIN_DIR}" "${AUR_GIT_DIR}")
  if [[ "${SKIP_WIKI_PROCESS}" != true ]]; then
    [[ -n "${WIKI_DIR}" && -d "${WIKI_DIR}" ]] || {
      log_error "Set PACSEA_WIKI_DIR to a clean wiki clone or use --skip-wiki."
      return 1
    }
    WIKI_DIR="$(realpath "${WIKI_DIR}")" || return 1
    repositories+=("${WIKI_DIR}")
  fi
  for directory in "${repositories[@]}"; do
    repository_root="$(git -C "${directory}" rev-parse --show-toplevel)" || {
      log_error "Not a Git repository: ${directory}"
      return 1
    }
    [[ "$(realpath "${directory}")" == "$(realpath "${repository_root}")" ]] || {
      log_error "Configure the repository root, not a subdirectory: ${directory}"
      return 1
    }
    tree_status="$(git -C "${directory}" status --porcelain)" || {
      log_error "Cannot inspect repository: ${directory}"
      return 1
    }
    [[ -z "${tree_status}" ]] || {
      log_error "Unattended release requires a clean repository: ${directory}"
      return 1
    }
  done
  if [[ "${START_FROM_PHASE}" != 5 ]]; then
    [[ "$(git -C "${PACSEA_DIR}" branch --show-current)" == main ]] || {
      log_error "Full unattended releases must start on main."
      return 1
    }
    if git -C "${PACSEA_DIR}" rev-parse --verify --quiet "refs/tags/v${version}" >/dev/null; then
      log_error "Tag v${version} already exists; unattended releases never recreate tags."
      return 1
    fi
    remote_status=0
    git -C "${PACSEA_DIR}" ls-remote --exit-code --tags origin "refs/tags/v${version}" >/dev/null || remote_status=$?
    if [[ "${remote_status}" != 2 ]]; then
      log_error "Remote tag v${version} exists or its absence could not be verified."
      return 1
    fi
    if [[ "${SKIP_DOCS}" != true ]]; then
      [[ "${DOCS_PREPARED}" == true && -s "${PACSEA_DIR}/dev/RELEASES/RELEASE_v${version}.md" ]] || {
        log_error "Prepare and commit release notes, then use --docs-prepared; or explicitly use --skip-docs."
        return 1
      }
    fi
  fi
}

# Share a finite deadline between both release assets, with bounded HTTP requests.
wait_for_unattended_assets() {
  local tag="${1}" asset remaining request_timeout
  local deadline=$((SECONDS + ASSET_TIMEOUT_SECONDS))
  for asset in "${RELEASE_ASSET_X86_64}" "${RELEASE_ASSET_AARCH64}"; do
    while true; do
      remaining=$((deadline - SECONDS))
      request_timeout=20
      (( remaining >= request_timeout )) || request_timeout=$((remaining > 0 ? remaining : 1))
      if curl --fail --silent --show-error --location --head --connect-timeout 10 --max-time "${request_timeout}" \
        "https://github.com/${RELEASE_REPO}/releases/download/${tag}/${asset}" >/dev/null 2>&1; then
        break
      fi
      remaining=$((deadline - SECONDS))
      if (( remaining <= 0 )); then
        log_error "Timed out waiting for ${tag}/${asset}; no AUR package was pushed."
        return 1
      fi
      log_info "Waiting for ${tag}/${asset} (${remaining}s remaining)..."
      if (( remaining > ASSET_POLL_INTERVAL_SECONDS )); then
        sleep "${ASSET_POLL_INTERVAL_SECONDS}"
      else
        sleep "${remaining}"
      fi
    done
  done
}

# Commit only the named release-owned files and propagate every Git failure.
commit_release_files() {
  local directory="${1}" message="${2}" diff_status=0
  shift 2
  git -C "${directory}" add -- "$@" || return 1
  git -C "${directory}" diff --cached --quiet || diff_status=$?
  if [[ "${diff_status}" == 0 ]]; then
    log_info "No changes to commit in ${directory}"
  elif [[ "${diff_status}" == 1 ]]; then
    git -C "${directory}" commit -m "${message}" || return 1
  else
    log_error "Cannot inspect staged changes in ${directory}"
    return 1
  fi
}

# Run full-release gates before tag publication; prepared documents are not rewritten.
prepare_unattended_version() {
  local version="${1}"
  log_info "Using prepared documentation; manual README/wiki editing is skipped."
  [[ "${SKIP_DOCS}" != true ]] || log_warn "Documentation/announcement updates explicitly skipped."
  sed -i "s/^version = \".*\"/version = \"${version}\"/" "${PACSEA_DIR}/Cargo.toml" || return 1
  cd "${PACSEA_DIR}" || return 1
  cargo fmt --all || return 1
  cargo clippy --all-targets --all-features -- -D warnings || return 1
  cargo check || return 1
  cargo test -- --test-threads=1 || return 1
  # The AUR recipe runs release-mode tests as well as the repository's debug gate.
  cargo test --release --all-features -- --test-threads=1 || return 1
  cargo audit || return 1
  cargo deny check || return 1
  gitleaks detect --source "${PACSEA_DIR}" --no-banner --redact || return 1
  cargo build --locked --release || return 1
  if [[ "${SKIP_CRATES}" != true ]]; then
    cargo publish --dry-run || return 1
  fi
  commit_release_files "${PACSEA_DIR}" "Release v${version}" Cargo.toml Cargo.lock || return 1
  git -C "${PACSEA_DIR}" push origin || return 1
  git -C "${PACSEA_DIR}" tag -m "Release v${version}" "v${version}" || return 1
  git -C "${PACSEA_DIR}" push origin "v${version}" || return 1
  mark_done "Published tag v${version}"
  if [[ "${SKIP_CRATES}" != true ]]; then
    cargo publish || return 1
  fi
}

# Prepare and verify both AUR recipes before publishing either repository.
publish_unattended_aur() {
  local version="${1}" directory current
  wait_for_unattended_assets "v${version}" || return 1
  for directory in "${AUR_BIN_DIR}" "${AUR_GIT_DIR}"; do
    current="$(sed -n 's/^pkgver=//p' "${directory}/PKGBUILD")"
    if [[ "${current}" != "${version}" ]]; then
      sed -i "s/^pkgver=.*/pkgver=${version}/" "${directory}/PKGBUILD" || return 1
      apply_pkgrel_to_pkgbuild "${directory}/PKGBUILD" "${PKGREL_MODE}" || return 1
    elif [[ "${PKGREL_CLI_SET}" == true ]]; then
      apply_pkgrel_to_pkgbuild "${directory}/PKGBUILD" "${PKGREL_MODE}" || return 1
    fi
  done
  (
    cd "${AUR_BIN_DIR}" || exit 1
    "${UPDATE_SHA_SCRIPT}" --pkgbuild "${AUR_BIN_DIR}/PKGBUILD" --repo "${RELEASE_REPO}" \
      --version "${version}" --tag "v${version}" --yes --update-srcinfo
  ) || return 1
  for directory in "${AUR_BIN_DIR}" "${AUR_GIT_DIR}"; do
    (
      cd "${directory}" || exit 1
      makepkg --nobuild --noconfirm || exit 1
      makepkg --printsrcinfo > .SRCINFO || exit 1
    ) || return 1
  done
  mark_done "Verified checksums and sources for both AUR packages"
  for directory in "${AUR_BIN_DIR}" "${AUR_GIT_DIR}"; do
    commit_release_files "${directory}" "Update Pacsea to v${version}" PKGBUILD .SRCINFO || return 1
    git -C "${directory}" push origin HEAD:master || return 1
    mark_done "Pushed ${directory}"
  done
  cp "${AUR_BIN_DIR}/PKGBUILD" "${PACSEA_DIR}/PKGBUILD-bin" || return 1
  cp "${AUR_GIT_DIR}/PKGBUILD" "${PACSEA_DIR}/PKGBUILD-git" || return 1
  commit_release_files "${PACSEA_DIR}" "Update PKGBUILDs for v${version}" PKGBUILD-bin PKGBUILD-git || return 1
  git -C "${PACSEA_DIR}" push origin || return 1
  if [[ "${SKIP_WIKI_PROCESS}" != true && -n "${WIKI_DIR}" && -d "${WIKI_DIR}" ]]; then
    git -C "${WIKI_DIR}" push origin || return 1
  else
    log_info "Wiki publishing skipped."
  fi
}

# Entry point for opt-in unattended execution; never delegates decisions to stdin.
run_unattended_release() {
  local version="${1}" status=0
  validate_unattended_release "${version}" || return 1
  if [[ "${DRY_RUN}" == true ]]; then
    log_info "[DRY-RUN] Unattended release v${version}; pkgrel=${PKGREL_MODE}"
    if [[ "${START_FROM_PHASE}" != 5 ]]; then
      log_info "[DRY-RUN] Would prepare the version, run all checks, then commit/push and publish the tag."
      [[ "${SKIP_CRATES}" == true ]] || log_info "[DRY-RUN] Would verify and publish to crates.io."
    fi
    log_info "[DRY-RUN] Would wait for both assets, refresh checksums/.SRCINFO, verify both AUR sources, then commit and push."
    return 0
  fi
  initialize_release_report || return 1
  enable_report_mirroring || return 1
  set_release_report_version_in_filename "${version}" || return 1
  if [[ "${START_FROM_PHASE}" != 5 ]]; then
    prepare_unattended_version "${version}" || status=$?
  fi
  if [[ "${status}" == 0 ]]; then
    publish_unattended_aur "${version}" || status=$?
  fi
  if [[ "${status}" != 0 ]]; then
    log_error "Release stopped; review completed steps and repository state before retrying."
    write_release_report failed
    return "${status}"
  fi
  log_success "Unattended release completed for v${version}"
  write_release_report success
}
