-- Sample data for `make db-seed`. Safe to run more than once.
CREATE TABLE IF NOT EXISTS customers (id int PRIMARY KEY, name text NOT NULL, email text, city text);
INSERT INTO customers VALUES
  (1, 'Aiko Tanaka', 'aiko@example.com', 'Osaka'),
  (2, 'Somchai Dee', 'somchai@example.com', 'Bangkok'),
  (3, 'Mina Park', 'mina@example.com', 'Seoul'),
  (4, 'Lucas Silva', NULL, 'Lisbon'),
  (5, 'Nara Wong', 'nara@example.com', 'Chiang Mai')
ON CONFLICT (id) DO NOTHING;
CREATE TABLE IF NOT EXISTS orders (id serial PRIMARY KEY, customer_id int REFERENCES customers(id), total numeric(10,2), status text DEFAULT 'pending');
INSERT INTO orders (id, customer_id, total, status) VALUES (1, 1, 120.50, 'paid'), (2, 2, 45.00, 'pending'), (3, 2, 310.00, 'paid')
ON CONFLICT (id) DO NOTHING;
SELECT setval(pg_get_serial_sequence('orders', 'id'), (SELECT max(id) FROM orders));
CREATE TABLE IF NOT EXISTS files (id int PRIMARY KEY, label text, data bytea);
INSERT INTO files VALUES (1, 'bytes', '\xdeadbeef00ff'), (2, 'text', 'hello') ON CONFLICT (id) DO NOTHING;
