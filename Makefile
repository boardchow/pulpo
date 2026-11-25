.PHONY: test run docker bundle install

APPS ?= /Applications
VERSION = $(shell sed -n 's/^version = "\(.*\)"/\1/p' crates/pulpo-desktop/Cargo.toml | head -1)

test:
	cargo test

run:
	cargo run -p pulpo-desktop

docker:
	cargo test -p pulpo-server sets_up_any_compose_project -- --ignored

bundle:
	cargo build --release -p pulpo-desktop
	rm -rf target/Pulpo.app
	mkdir -p target/Pulpo.app/Contents/MacOS target/Pulpo.app/Contents/Resources
	cp target/release/pulpo-desktop target/Pulpo.app/Contents/MacOS/pulpo-desktop
	cp packaging/Pulpo.icns target/Pulpo.app/Contents/Resources/Pulpo.icns
	sed 's/@VERSION@/$(VERSION)/g' packaging/Info.plist > target/Pulpo.app/Contents/Info.plist
	codesign --force --sign - target/Pulpo.app

install: bundle
	rm -rf "$(APPS)/Pulpo.app.new" "$(APPS)/Pulpo.app.old"
	cp -R target/Pulpo.app "$(APPS)/Pulpo.app.new"
	[ ! -e "$(APPS)/Pulpo.app" ] || mv "$(APPS)/Pulpo.app" "$(APPS)/Pulpo.app.old"
	mv "$(APPS)/Pulpo.app.new" "$(APPS)/Pulpo.app"
	rm -rf "$(APPS)/Pulpo.app.old"
	touch "$(APPS)/Pulpo.app"
	/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$(APPS)/Pulpo.app"
