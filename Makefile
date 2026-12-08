.DEFAULT_GOAL := help

APP_NAME ?= Spread
APP_DIR ?= $(HOME)/Applications/$(APP_NAME).app
BUNDLE_DIR ?= target/release/$(APP_NAME).app
BUNDLE_ID ?= com.samuelcolvin.spread
LSREGISTER ?= /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister

.PHONY: .cargo
.cargo: ## Check that cargo is installed
	@cargo --version || echo 'Please install cargo: https://github.com/rust-lang/cargo'

.PHONY: install-dev
install-dev: .cargo ## Install dependencies and set up pre-commit hooks
	cargo build
	uvx prek install --install-hooks

.PHONY: install-cli
install-cli: .cargo ## Install the spread CLI
	cargo install --path . --locked

.PHONY: install-macos
install-macos: install-cli macos-app ## Install the spread CLI and macOS app bundle

.PHONY: macos-icons
macos-icons: ## Generate macOS app and document icons
	scripts/generate_macos_icons.sh

.PHONY: macos-bundle
macos-bundle: .cargo ## Build Spread.app into target/release without installing it
	cargo build --release --locked
	rm -rf "$(BUNDLE_DIR)"
	install -d "$(BUNDLE_DIR)/Contents/MacOS" "$(BUNDLE_DIR)/Contents/Resources"
	install -m 755 target/release/spread "$(BUNDLE_DIR)/Contents/MacOS/spread"
	install -m 644 packaging/macos/Info.plist "$(BUNDLE_DIR)/Contents/Info.plist"
	install -m 644 packaging/macos/Spread.icns "$(BUNDLE_DIR)/Contents/Resources/Spread.icns"
	# ad-hoc sign the whole bundle, the linker only signs the bare executable
	codesign --force --sign - "$(BUNDLE_DIR)"
	codesign --verify --strict "$(BUNDLE_DIR)"
	@echo "Built $(BUNDLE_DIR)"

.PHONY: macos-app
macos-app: macos-bundle ## Build and install Spread.app for Finder integration
	rm -rf "$(APP_DIR)"
	install -d "$(dir $(APP_DIR))"
	ditto "$(BUNDLE_DIR)" "$(APP_DIR)"
	@echo "Installed $(APP_DIR)"
	@echo "Registering Spread.app with macOS Launch Services"
	"$(LSREGISTER)" -f "$(APP_DIR)"

.PHONY: format
format: .cargo ## Format Rust code with rustfmt
	cargo fmt --all

.PHONY: check
check: .cargo ## Check Rust code with clippy
	cargo clippy --all-targets -- -D warnings

.PHONY: lint
lint: check ## Alias for make check

.PHONY: test
test: .cargo ## Run Rust unit tests
	cargo test

# (must stay last!)
.PHONY: help
help: ## Show this help (usage: make help)
	@echo "Usage: make [recipe]"
	@echo "Recipes:"
	@awk '/^[a-zA-Z0-9_-]+:.*?##/ { \
	    helpMessage = match($$0, /## (.*)/); \
	        if (helpMessage) { \
	            recipe = $$1; \
	            sub(/:/, "", recipe); \
	            printf "  \033[36mmake %-20s\033[0m %s\n", recipe, substr($$0, RSTART + 3, RLENGTH); \
	    } \
	}' $(MAKEFILE_LIST)
