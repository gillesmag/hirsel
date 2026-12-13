import {local, replace, type Answer, type Command, type Scope as ScopeOf, type Viewable} from './client/local.js';
export {}
type Card = Readonly<{id:bigint,title:string,column:string,revision:bigint}>
type Board = Readonly<{project:bigint,range:'all'|'recent'}>
type Move = Readonly<{project:bigint,card:bigint,column:string,expected:bigint}>
type Filter = Readonly<{column:string,text:string}>
type Key = readonly [bigint,bigint]
type BoardQuery = {
  args: Board
  slots: {
    cards: {row: Card, key: Key, kind: 'table', disclosed: true}
    comments: {row: {readonly body: string}, key: bigint, kind: 'table', disclosed: false}
  }
}
type Scope = ScopeOf<BoardQuery>
type Decision = {tag:"Ok", value:Card} | {tag:"Error", reason:"Conflict"}
declare const api:{
  subscribeDecoded:{modules:{work:{entries:{board:(args:Board)=>Viewable<BoardQuery>}}}}
  call:{modules:{work:{entries:{move_card:Command<Move>}}}}
}
declare const move:(card:Card, edit:Move)=>Decision
declare const filter:Filter, edit:Move, render:(value:Answer<readonly Card[]>)=>void

// Example starts
const {board} = api.subscribeDecoded.modules.work.entries
const {move_card: moveCard} = api.call.modules.work.entries
const predictMove = replace(moveCard, "cards", m => [m.project, m.card], move)
const view = local(board({project: 7n, range: "all"}), [predictMove])

const cardsFor = (v: Scope, q: Filter) => v.rows("cards").map(cards =>
  cards.filter(c => c.column === q.column && c.title.includes(q.text)))
const cardAt = (v: Scope, id: bigint) => v.point("cards", [v.args.project, id])

const stop = view.watch(cardsFor, filter, render)
const saved = await view.pin()
const answer = view.read(cardAt, 42n)
const impact = view.read(cardsFor, filter, {with: [[moveCard, edit]]})
const pending = moveCard(edit)
await pending.stored
stop()
view.close()
// Example ends

function checkTypes(v:typeof view) {
  const x = v.read(cardAt,1n)
  if (x.tag==='Ready') {
    const found:Card|undefined = x.observation.value
    // @ts-expect-error a proven absence is still possible
    const definite:Card = x.observation.value
  }
  // @ts-expect-error an unanswered read has no observation
  x.observation
  // @ts-expect-error ids are u64
  v.read(cardAt, "one")
  // @ts-expect-error no access to the private membership table
  v.read((s:Scope)=>s.rows('membership'),undefined)
  // @ts-expect-error non-domain call cannot participate in a draft
  v.read(cardAt,1n,{with:[[async (_:Move)=>{},edit]]})
  // @ts-expect-error the command takes a full expected-revision edit
  v.read(cardAt,1n,{with:[[moveCard,{card:1n}]]})
  // @ts-expect-error point requires a slot that discloses its public range
  v.read((s:Scope)=>s.point("comments",[1n,2n]),undefined)
  // @ts-expect-error trial answers can never be committed
  const exact:Answer<readonly Card[]> = v.read(cardsFor,filter,{with:[[moveCard,edit]]})
  // @ts-expect-error a rule must replace a row of the slot's own key type
  local(board({project: 7n, range: "all"}), [replace(moveCard, "cards", m => m.card, move)])
  // @ts-expect-error a rule cannot name a slot the query does not publish
  local(board({project: 7n, range: "all"}), [replace(moveCard, "membership", m => [m.project, m.card], move)])
}
