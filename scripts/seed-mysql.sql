-- Sample data for `make db-seed`. Safe to run more than once.
CREATE TABLE IF NOT EXISTS customers (id int PRIMARY KEY, name varchar(100) NOT NULL, email varchar(200), city varchar(100));
INSERT IGNORE INTO customers VALUES
  (1, 'Aiko Tanaka', 'aiko@example.com', 'Osaka'),
  (2, 'Somchai Dee', 'somchai@example.com', 'Bangkok'),
  (3, 'Mina Park', 'mina@example.com', 'Seoul'),
  (4, 'Lucas Silva', NULL, 'Lisbon'),
  (5, 'Nara Wong', 'nara@example.com', 'Chiang Mai');
CREATE TABLE IF NOT EXISTS orders (id int AUTO_INCREMENT PRIMARY KEY, customer_id int, total decimal(10,2), status varchar(20) DEFAULT 'pending', FOREIGN KEY (customer_id) REFERENCES customers(id));
INSERT IGNORE INTO orders (id, customer_id, total, status) VALUES (1, 1, 120.50, 'paid'), (2, 2, 45.00, 'pending'), (3, 2, 310.00, 'paid');
CREATE TABLE IF NOT EXISTS files (id int PRIMARY KEY, label varchar(50), data varbinary(64));
INSERT IGNORE INTO files VALUES (1, 'bytes', X'DEADBEEF00FF'), (2, 'text', 'hello');
