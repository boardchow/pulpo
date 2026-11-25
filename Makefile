.PHONY: test run docker

test:
	cargo test

run:
	cargo run -p pulpo-app

docker:
	cargo test -p pulpo-server sets_up_any_compose_project -- --ignored
