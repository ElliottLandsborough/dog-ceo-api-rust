SHELL := /bin/bash

CARGO ?= $(HOME)/.cargo/bin/cargo
TARGET_CPU ?= x86-64-v3

RUNTIME_IMAGE_NAME ?= localhost/dog-ceo-api-rust:runtime
RUNTIME_IMAGE_TAR ?= dog_ceo_api_rust_runtime.tar
IMAGES_IMAGE_NAME ?= dog-ceo-static:images
IMAGES_IMAGE_TAR ?= dog_ceo_static_images.tar
R2_UPLOADER_IMAGE_NAME ?= dog-ceo-r2-uploader:latest
PREPARED_IMAGES_IMAGE ?= lhr.vultrcr.com/dogceo/dog-ceo-images-prep:latest
PREPARED_IMAGE_PLATFORMS ?= linux/amd64,linux/arm64
R2_ENDPOINT_URL ?=
R2_BUCKET ?=
R2_PREFIX ?= breeds
R2_DESTINATION = s3://$(R2_BUCKET)$(if $(strip $(R2_PREFIX)),/$(strip $(R2_PREFIX)))
# Where deploy-to-production runs the API: an SSH alias from ~/.ssh/config,
# and the port on that server, which the load balancer's nginx forwards to.
DEPLOY_HOST ?= tango-delta-001-deploy
DEPLOY_PORT ?= 10081
PUBLIC_URL ?= https://dog.ceo
# The static images targets below still use these.
REMOTE_HOST ?= tango-delta-001-deploy
REMOTE_SSH_USER ?= deploy
REMOTE_CONN ?= $(REMOTE_SSH_USER)@$(REMOTE_HOST)
REMOTE_PLATFORM ?= linux/amd64
LOCAL_PLATFORM ?= linux/arm64
REMOTE_ENGINE ?= podman
REMOTE_BASE_DIR ?= /home/$(REMOTE_SSH_USER)/dog-ceo-api-rust
IMAGES_CONTAINER_NAME ?= dog_ceo_api_images
IMAGES_HOST_PORT ?= 10080
IMAGES_CONTAINER_PORT ?= 8080
REMOTE_TMPFS ?= /tmp:rw,noexec,nosuid,nodev,size=64m
REMOTE_EXTRA_RUN_ARGS ?=
TEMPIMAGES_DIR ?= tempimages
IMAGES_REPO ?= https://github.com/jigsawpieces/dog-api-images.git
BREED_CHECK_DIR ?= tools/breed-check
BREED_CHECK_PYTHON ?= python3.12
BREED_CHECK_ARGS ?=

.PHONY: help check test coverage headers build build-release run run-prod parity parity-start clean \
	fetch-images refresh-images require-images cleanup-images build-prepared-images push-prepared-images refresh-manifest build-runtime-image build-static-image build-r2-uploader deploy-to-r2 require-r2-config save-static-image save-runtime-image \
	run-remote-static stop-remote-static run-remote-images deploy-to-production verify-remote delete-local-tars remote-logs remote-logs-static remote-logs-images \
	compare-subbreed-outputs breed-check-setup breed-check \
	checks-code checks-live pre-deploy require-clean-and-pushed require-manifest-unchanged

help:
	@echo "Available targets:"
	@echo "  make check         - cargo check"
	@echo "  make test          - cargo test"
	@echo "  make coverage      - cargo llvm-cov: run the tests and write lcov.info (needs cargo-llvm-cov)"
	@echo "  make headers       - verify public API and image response headers"
	@echo "  make build         - cargo build"
	@echo "  make build-release - cargo build --release"
	@echo "  make run           - cargo run"
	@echo "  make run-prod      - run ./run-prod.sh"
	@echo "  make parity        - run parity checks against an already running local server"
	@echo "  make parity-start  - start local server, run parity checks, then stop server"
	@echo "  make compare-subbreed-outputs - start local server and diff sub-breed edge cases against prod"
	@echo "  make checks-code   - check and test the code (CI runs this)"
	@echo "  make checks-live   - headers, parity and sub-breed comparison against prod (CI runs this)"
	@echo "  make pre-deploy    - clean-and-pushed check, then checks-code and checks-live"
	@echo "  make clean         - cargo clean"
	@echo "  make fetch-images        - one-time clone of dog-api-images into $(TEMPIMAGES_DIR)"
	@echo "  make refresh-images      - update existing $(TEMPIMAGES_DIR) with latest upstream"
	@echo "  make cleanup-images      - remove local $(TEMPIMAGES_DIR) clone"
	@echo "  make breed-check-setup   - one-time: create the breed classifier's Python venv"
	@echo "  make breed-check         - classify $(TEMPIMAGES_DIR) with all three models (BREED_CHECK_ARGS=... to pass options)"
	@echo "  make build-prepared-images - build processed-image artifact container from images/Dockerfile"
	@echo "  make push-prepared-images  - push processed-image artifact container to registry"
	@echo "  make refresh-manifest      - update local manifest.nul from the prepared image set"
	@echo "  make build-runtime-image   - build runtime API image (linux/amd64, target=runtime)"
	@echo "  make build-static-image    - build static files image (linux/amd64, target=images)"
	@echo "  make upload-r2             - mirror processed JPG files to Cloudflare R2"
	@echo "  make save-image            - save both runtime and images images to tar files"
	@echo "  make run-remote-static     - run static files container published on host port $(IMAGES_HOST_PORT)"
	@echo "  make run-remote-images     - alias for run-remote-static"
	@echo "  make deploy-to-production  - pre-deploy, build, run the API on $(DEPLOY_HOST) port $(DEPLOY_PORT), then verify-remote"
	@echo "  make verify-remote         - check the deployed API at $(PUBLIC_URL)/api (new process, routes, headers)"
	@echo "  make remote-logs           - tail API logs from the remote host"
	@echo "  make remote-logs-static    - tail static files logs from the remote host"
	@echo "  make remote-logs-images    - alias for remote-logs-static"
	@echo ""
	@echo "Deploy vars:"
	@echo "  DEPLOY_HOST=$(DEPLOY_HOST)"
	@echo "  DEPLOY_PORT=$(DEPLOY_PORT)"
	@echo ""
	@echo "Static images vars:"
	@echo "  REMOTE_SSH_USER=$(REMOTE_SSH_USER)"
	@echo "  REMOTE_ENGINE=$(REMOTE_ENGINE)"
	@echo "  LOCAL_PLATFORM=$(LOCAL_PLATFORM)"
	@echo "  REMOTE_TMPFS=$(REMOTE_TMPFS)"
	@echo "  REMOTE_EXTRA_RUN_ARGS=$(REMOTE_EXTRA_RUN_ARGS)"
	@echo "  PREPARED_IMAGES_IMAGE=$(PREPARED_IMAGES_IMAGE)"
	@echo "  PREPARED_IMAGE_PLATFORMS=$(PREPARED_IMAGE_PLATFORMS)"
	@echo "  R2_ENDPOINT_URL=$(R2_ENDPOINT_URL)"
	@echo "  R2_BUCKET=$(R2_BUCKET)"
	@echo "  R2_PREFIX=$(R2_PREFIX)"

check:
	$(CARGO) check

test:
	$(CARGO) test

# Install once with: cargo install cargo-llvm-cov (it adds llvm-tools itself).
coverage:
	$(CARGO) llvm-cov --lcov --output-path lcov.info
	$(CARGO) llvm-cov report --summary-only

headers:
	./tools/scripts/check_public_headers.sh

build:
	$(CARGO) build

build-release:
	$(CARGO) build --release

run:
	$(CARGO) run

run-prod:
	./run-prod.sh

parity:
	./tools/scripts/parity_check.sh

parity-start:
	./tools/scripts/parity_check.sh --start-local

clean:
	$(CARGO) clean

fetch-images:
	@if [[ -d "$(TEMPIMAGES_DIR)" ]]; then \
		echo "$(TEMPIMAGES_DIR) already exists; skipping clone"; \
	else \
		git clone --depth 1 --single-branch $(IMAGES_REPO) $(TEMPIMAGES_DIR); \
		rm -rf $(TEMPIMAGES_DIR)/.git $(TEMPIMAGES_DIR)/.gitignore $(TEMPIMAGES_DIR)/README.md $(TEMPIMAGES_DIR)/LICENSE; \
	fi

refresh-images:
	@if [[ ! -d "$(TEMPIMAGES_DIR)" ]]; then \
		echo "$(TEMPIMAGES_DIR) not found; run 'make fetch-images' first"; \
		exit 1; \
	fi
	rm -rf $(TEMPIMAGES_DIR)
	git clone --depth 1 --single-branch $(IMAGES_REPO) $(TEMPIMAGES_DIR)
	rm -rf $(TEMPIMAGES_DIR)/.git $(TEMPIMAGES_DIR)/.gitignore $(TEMPIMAGES_DIR)/README.md $(TEMPIMAGES_DIR)/LICENSE

require-images:
	@test -d $(TEMPIMAGES_DIR) || { echo "missing $(TEMPIMAGES_DIR); run 'make fetch-images' first"; exit 1; }

cleanup-images:
	rm -rf $(TEMPIMAGES_DIR)

breed-check-setup:
	$(BREED_CHECK_PYTHON) -m venv $(BREED_CHECK_DIR)/.venv
	$(BREED_CHECK_DIR)/.venv/bin/pip install -r $(BREED_CHECK_DIR)/requirements.txt

breed-check: require-images
	@test -x $(BREED_CHECK_DIR)/.venv/bin/python || { echo "missing venv; run 'make breed-check-setup' first"; exit 1; }
	$(BREED_CHECK_DIR)/.venv/bin/python $(BREED_CHECK_DIR)/check_breeds.py --images $(TEMPIMAGES_DIR) $(BREED_CHECK_ARGS)

build-prepared-images: require-images
	docker build --platform $(LOCAL_PLATFORM) -f images/Dockerfile -t $(PREPARED_IMAGES_IMAGE) .

push-prepared-images: require-images
	docker buildx build --platform $(PREPARED_IMAGE_PLATFORMS) -f images/Dockerfile --push --provenance=false --sbom=false --output type=registry,name=$(PREPARED_IMAGES_IMAGE),oci-mediatypes=true,compression=zstd,compression-level=10,force-compression=true .

refresh-manifest:
	docker buildx build --platform $(REMOTE_PLATFORM) --build-arg PREPARED_IMAGES_IMAGE="$(PREPARED_IMAGES_IMAGE)" --target manifest-export --output type=local,dest=. .

# GIT_COMMIT is shown under `build` in /stats and checked by verify-remote.
build-runtime-image: refresh-manifest
	docker build --platform $(REMOTE_PLATFORM) --build-arg PREPARED_IMAGES_IMAGE="$(PREPARED_IMAGES_IMAGE)" --build-arg RUST_TARGET_CPU="$(TARGET_CPU)" --build-arg GIT_COMMIT="$$(git rev-parse HEAD)" --target runtime -t $(RUNTIME_IMAGE_NAME) .

build-static-image:
	docker build --platform $(REMOTE_PLATFORM) --build-arg PREPARED_IMAGES_IMAGE="$(PREPARED_IMAGES_IMAGE)" --target images -t $(IMAGES_IMAGE_NAME) .

require-r2-config:
	@test -n "$(R2_ENDPOINT_URL)" || { echo "missing R2_ENDPOINT_URL"; exit 1; }
	@test -n "$(R2_BUCKET)" || { echo "missing R2_BUCKET"; exit 1; }
	@test -n "$(R2_PREFIX)" || { echo "R2_PREFIX must be nonempty when mirroring with --delete"; exit 1; }
	@test -n "$$AWS_ACCESS_KEY_ID" || { echo "missing AWS_ACCESS_KEY_ID"; exit 1; }
	@test -n "$$AWS_SECRET_ACCESS_KEY" || { echo "missing AWS_SECRET_ACCESS_KEY"; exit 1; }

build-r2-uploader:
	docker build --platform $(LOCAL_PLATFORM) --build-arg PREPARED_IMAGES_IMAGE="$(PREPARED_IMAGES_IMAGE)" --target r2-uploader -t $(R2_UPLOADER_IMAGE_NAME) .

deploy-to-r2: require-r2-config build-r2-uploader
	docker run --rm --platform $(LOCAL_PLATFORM) \
		-e AWS_ACCESS_KEY_ID \
		-e AWS_SECRET_ACCESS_KEY \
		-e AWS_SESSION_TOKEN \
		-e AWS_DEFAULT_REGION=auto \
		$(R2_UPLOADER_IMAGE_NAME) \
		s3 sync /images/ "$(R2_DESTINATION)/" \
		--endpoint-url "$(R2_ENDPOINT_URL)" \
		--delete \
		--exclude "*" \
		--include "*.jpg" \
		--content-type "image/jpeg" \
		--cache-control "public, max-age=3600" \
		--only-show-errors

save-runtime-image: build-runtime-image
	docker save $(RUNTIME_IMAGE_NAME) -o $(RUNTIME_IMAGE_TAR)

save-static-image: build-static-image
	docker save $(IMAGES_IMAGE_NAME) -o $(IMAGES_IMAGE_TAR)

delete-local-tars:
	rm -f $(RUNTIME_IMAGE_TAR) $(IMAGES_IMAGE_TAR)

run-remote-static:
	ssh $(REMOTE_CONN) "$(REMOTE_ENGINE) load -i $(REMOTE_BASE_DIR)/$(IMAGES_IMAGE_TAR)"
	ssh $(REMOTE_CONN) "$(REMOTE_ENGINE) rm -f $(IMAGES_CONTAINER_NAME) >/dev/null 2>&1 || true"
	ssh $(REMOTE_CONN) "$(REMOTE_ENGINE) run -d --restart unless-stopped --read-only --tmpfs $(REMOTE_TMPFS) --platform $(REMOTE_PLATFORM) -p $(IMAGES_HOST_PORT):$(IMAGES_CONTAINER_PORT) $(REMOTE_EXTRA_RUN_ARGS) --name $(IMAGES_CONTAINER_NAME) $(IMAGES_IMAGE_NAME)"
	ssh $(REMOTE_CONN) 'set -euo pipefail; uid=$$(id -u); export XDG_RUNTIME_DIR="/run/user/$$uid"; export DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$$uid/bus"; mkdir -p ~/.config/systemd/user; $(REMOTE_ENGINE) generate systemd --name $(IMAGES_CONTAINER_NAME) --files --new; mv -f container-$(IMAGES_CONTAINER_NAME).service ~/.config/systemd/user/; systemctl --user daemon-reload; systemctl --user enable --now container-$(IMAGES_CONTAINER_NAME).service'
	ssh $(REMOTE_CONN) "rm -f $(REMOTE_BASE_DIR)/$(IMAGES_IMAGE_TAR)"

stop-remote-static:
	ssh $(REMOTE_CONN) "systemctl --user stop container-$(IMAGES_CONTAINER_NAME).service || true"
	ssh $(REMOTE_CONN) "$(REMOTE_ENGINE) rm -f $(IMAGES_CONTAINER_NAME) >/dev/null 2>&1 || true"

run-remote-images: run-remote-static

# The checks. CI runs checks-code and checks-live (in parallel jobs), and
# pre-deploy runs both, so a check added to either runs in both places.
checks-code: check test

checks-live: headers parity-start compare-subbreed-outputs

# Everything that must pass before a deploy: the code being deployed is
# committed and pushed (so CI has run on exactly this commit), then the same
# checks CI runs.
pre-deploy: require-clean-and-pushed checks-code checks-live

require-clean-and-pushed:
	@if [[ -n "$$(git status --porcelain)" ]]; then \
		echo "Uncommitted changes; commit and push them (and let CI pass) before deploying:"; \
		git status --short; \
		exit 1; \
	fi
	@git fetch --quiet origin
	@upstream=$$(git rev-parse --abbrev-ref --symbolic-full-name @{u} 2>/dev/null) || { \
		echo "Branch $$(git branch --show-current) has no upstream; push it before deploying"; \
		exit 1; \
	}; \
	if [[ "$$(git rev-parse HEAD)" != "$$(git rev-parse @{u})" ]]; then \
		echo "HEAD ($$(git rev-parse --short HEAD)) differs from $$upstream ($$(git rev-parse --short @{u})); push or pull before deploying"; \
		exit 1; \
	fi; \
	echo "Working tree is clean and HEAD is pushed to $$upstream"

# build-runtime-image refreshes manifest.nul from the prepared image set. If
# that changed it, the image holds a manifest CI never tested, so stop before
# deploying it.
require-manifest-unchanged:
	@if ! git diff --quiet -- manifest.nul; then \
		echo "The prepared image set changed manifest.nul. Commit and push it, let CI pass, then deploy again."; \
		exit 1; \
	fi

# Runs the pre-deploy checks, builds the image and hands it to scripts/deploy.sh,
# which runs it on the server as a systemd service, then checks the result.
deploy-to-production: pre-deploy save-runtime-image require-manifest-unchanged
	scripts/deploy.sh \
		--host $(DEPLOY_HOST) \
		--port $(DEPLOY_PORT) \
		--image-tar $(RUNTIME_IMAGE_TAR)
	rm -f $(RUNTIME_IMAGE_TAR)
	$(MAKE) verify-remote

# Checks the deployed API: the new process is answering (started in the last
# 15 minutes), it loaded the local manifest's images, every route and method
# answers as expected, and the public headers are right. Retries for about 30
# seconds while the new container starts. Long after a deploy, run it with
# MAX_AGE_SECONDS= to skip the process age check.
verify-remote:
	./tools/scripts/verify_production.sh $(PUBLIC_URL)
	./tools/scripts/check_public_headers.sh

remote-logs:
	ssh $(DEPLOY_HOST) podman logs -f dog_ceo_api_rust

remote-logs-static:
	ssh $(REMOTE_CONN) "$(REMOTE_ENGINE) logs -f $(IMAGES_CONTAINER_NAME)"

remote-logs-images: remote-logs-static

LOCAL  ?= http://localhost:3000
REMOTE ?= https://dog.ceo

# With LIVE_DIFF_OK=1 (CI sets it on pull requests, where a difference from
# prod is often the point of the change) differences are shown but do not fail.
# An unreachable server (exit 2) always fails.
LIVE_DIFF_OK ?= 0

compare-subbreed-outputs: ## Compare the local server with prod
	@status=0; bash ./tools/scripts/compare_subbreeds_local_remote.sh $(LOCAL) $(REMOTE) || status=$$?; \
	if [[ $$status -eq 1 && "$(LIVE_DIFF_OK)" == "1" ]]; then \
		echo "Differences from prod allowed (LIVE_DIFF_OK=1)"; \
		exit 0; \
	fi; \
	exit $$status